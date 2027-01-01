use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{bail, Result};

use crate::adapters::{get_adapter, AdapterFetchOptions, ProviderAdapter, ProviderName};
use crate::config::{strip_url_sensitive_parts, RadarCommand, RadarConfig};
use crate::diff::{
    compute_consumer_drift, reclassify_provider_state, reconcile_catalog, CatalogGuardOptions,
    ReconcileInput,
};
use crate::health::record_probe_sample;
use crate::probes::client::{ProbeClient, ProbeClientOptions};
use crate::probes::runner::{run_live_probes, RunProbesOptions};
use crate::profiles::{compute_profiles, ComputeProfilesOptions};
use crate::render::badge::emit_badges;
use crate::render::json::{emit_all_providers_json, emit_provider_json, BuildOutputOptions};
use crate::render::readme::{render_multi_provider_readme_section, replace_readme_section};
use crate::render::rss::{emit_rss_feed, RenderRssOptions};
use crate::render::site::emit_status_page;
use crate::serve::serve_dashboard;
use crate::state::{
    acquire_state_lock, commit_public_directory, load_overrides, load_state,
    load_tracked_consumers, prune_history, save_state, validate_state_struct, write_bytes_atomic,
    write_history_snapshot, write_text_atomic, PublicCommitHandle,
};
use crate::types::{
    locale_cmp, now_iso_utc, ChangeEvent, ConsumerDriftReport, NormalizedCatalogEntry,
    ProviderState, RadarState,
};
use crate::validate::validate_published_outputs;

static STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

fn all_persisted_states(state: &RadarState) -> Vec<ProviderState> {
    let mut list: Vec<ProviderState> = state.providers.values().cloned().collect();
    list.sort_by(|a, b| locale_cmp(&a.provider, &b.provider));
    list
}

fn provider_credentials(provider: ProviderName, config: &RadarConfig) -> (&str, &str) {
    match provider {
        ProviderName::Openrouter => (&config.openrouter_base_url, &config.openrouter_api_key),
        ProviderName::Kilo => (&config.kilo_base_url, &config.kilo_api_key),
    }
}

fn print_events(label: &str, events: &[ChangeEvent]) {
    println!("{label}: {}", events.len());
    for event in events {
        println!("  - [{}] {}", event.kind, event.summary);
    }
}

fn print_consumer_drift(reports: &[ConsumerDriftReport]) {
    if reports.is_empty() {
        return;
    }
    println!("\nConsumer Drift Report:");
    for report in reports {
        println!(
            "\n  {} (verified {}, default={} [{}]):",
            report.name,
            report.verified_at,
            report.default_model,
            report.default_model_status.as_str()
        );
        println!("    Still free: {}", report.still_free.len());
        if !report.flipped_paid.is_empty() {
            println!("    Flipped paid ({}):", report.flipped_paid.len());
            for entry in &report.flipped_paid {
                println!("      - {}: {}", entry.id, entry.note);
            }
        }
        if !report.missing_from_catalog.is_empty() {
            println!(
                "    Missing from catalog ({}):",
                report.missing_from_catalog.len()
            );
            for entry in &report.missing_from_catalog {
                println!("      - {}: {}", entry.id, entry.note);
            }
        }
        if !report.flagged_non_ideal.is_empty() {
            println!(
                "    Flagged non-ideal ({}):",
                report.flagged_non_ideal.len()
            );
            for entry in &report.flagged_non_ideal {
                println!("      - {}: {}", entry.id, entry.note);
            }
        }
        if !report.new_free_in_catalog.is_empty() {
            println!(
                "    New/unlisted free chat models ({}):",
                report.new_free_in_catalog.len()
            );
            for id in &report.new_free_in_catalog {
                println!("      - {id}");
            }
        }
    }
}

fn print_probe_summary(provider_state: &ProviderState, probed_ids: &[String]) {
    if probed_ids.is_empty() {
        return;
    }
    println!(
        "\nProbed {} models ({}):",
        provider_state.provider,
        probed_ids.len()
    );
    let flag = |ok: bool, skipped: Option<bool>| {
        if skipped == Some(true) {
            "skip"
        } else if ok {
            "ok"
        } else {
            "FAIL"
        }
    };
    for id in probed_ids {
        let Some(model) = provider_state.active_models.get(id) else {
            continue;
        };
        let Some(probes) = model.probes.as_ref() else {
            continue;
        };
        let vision_part = match probes.vision.as_ref() {
            Some(v) => format!(" vision={}", flag(v.ok, v.skipped)),
            None => String::new(),
        };
        let sr = model
            .health
            .as_ref()
            .and_then(|h| h.success_rate_7d)
            .map(|v| v.to_string())
            .unwrap_or_else(|| "n/a".to_string());
        let p50 = model
            .health
            .as_ref()
            .and_then(|h| h.latency_p50_ms)
            .map(|v| v.to_string())
            .unwrap_or_else(|| "n/a".to_string());
        println!(
            "  - {id}: chat={} tool={} noReason={} json={} math={}{vision_part} | 7d={sr} p50={p50}ms",
            flag(probes.chat_text.ok, probes.chat_text.skipped),
            flag(probes.tool_call.ok, probes.tool_call.skipped),
            flag(
                probes.reasoning_disableable.base.ok,
                probes.reasoning_disableable.base.skipped
            ),
            flag(probes.json_extraction.ok, probes.json_extraction.skipped),
            flag(probes.finance_math.ok, probes.finance_math.skipped),
        );
    }
}

fn print_profiles(provider_state: &ProviderState) {
    let Some(profiles) = provider_state.profiles.as_ref() else {
        return;
    };
    let fmt = |list: &[String]| {
        if list.is_empty() {
            "(none)".to_string()
        } else {
            list.join(", ")
        }
    };
    println!("\nProfiles ({}):", provider_state.provider);
    println!("  - coding-agent: {}", fmt(&profiles.coding_agent));
    println!("  - finance-json: {}", fmt(&profiles.finance_json));
    println!("  - fast-chat: {}", fmt(&profiles.fast_chat));
}

struct PendingHistory {
    state: ProviderState,
    new_events: Vec<ChangeEvent>,
}

fn commit_all_artifacts(
    config: &RadarConfig,
    state: &mut RadarState,
    save_state_file: bool,
    recompute_profiles: bool,
    provider_states: &[ProviderState],
    pending_history: &[PendingHistory],
    now_iso: &str,
) -> Result<()> {
    if provider_states.is_empty() {
        bail!("Refusing to publish zero provider states.");
    }

    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage_dir = std::env::temp_dir().join(format!(
        "free-llm-radar-stage-{}-{}-{seq}",
        std::process::id(),
        chrono::Utc::now().timestamp_millis()
    ));
    fs::create_dir_all(&stage_dir)?;

    let build_options = BuildOutputOptions {
        now_iso: Some(now_iso.to_string()),
        max_provider_age_hours: Some(config.max_provider_age_hours),
        allow_stealth_in_coding: config.allow_stealth_in_coding,
        allow_train_on_prompts_in_coding: config.allow_train_on_prompts_in_coding,
    };

    let mut emitted: Vec<PathBuf> = Vec::new();
    let mut public_handle: Option<PublicCommitHandle> = None;
    let mut state_backup: Option<Vec<u8>> = None;
    let mut had_state = false;
    let mut readme_backup: Option<String> = None;
    let mut state_written = false;
    let mut readme_written = false;
    let mut history_backups: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::new();
    let state_path = config.data_dir.join("state.json");

    let run_result: Result<()> = (|| {
        let output_states: Vec<ProviderState> = if recompute_profiles {
            provider_states
                .iter()
                .map(|ps| {
                    let mut cloned = ps.clone();
                    cloned.profiles = Some(compute_profiles(
                        &cloned.active_models,
                        &cloned.revoked,
                        cloned.profiles.as_ref(),
                        &ComputeProfilesOptions {
                            allow_stealth_in_coding: config.allow_stealth_in_coding,
                            allow_train_on_prompts_in_coding: config
                                .allow_train_on_prompts_in_coding,
                            now_iso: Some(now_iso.to_string()),
                            max_probe_age_hours: None,
                        },
                    ));
                    cloned
                })
                .collect()
        } else {
            provider_states.to_vec()
        };

        for ps in &output_states {
            let res = emit_provider_json(&stage_dir, ps, ps.provider == "kilo", &build_options)?;
            emitted.push(res.provider_path);
            emitted.extend(res.profile_paths);
        }

        let (all_path, all_output) =
            emit_all_providers_json(&stage_dir, &output_states, &build_options)?;
        emitted.push(all_path);

        emitted.push(emit_rss_feed(
            &stage_dir,
            provider_states,
            &RenderRssOptions::new(&config.feed_site_url),
        )?);
        emitted.extend(emit_badges(&stage_dir, &all_output)?);
        emitted.push(emit_status_page(&stage_dir, &all_output)?);

        validate_published_outputs(&stage_dir)?;

        let existing_readme = fs::read_to_string(&config.readme_path)?;
        let next_readme = replace_readme_section(
            &existing_readme,
            &render_multi_provider_readme_section(&output_states),
        )?;

        if save_state_file {
            for os in &output_states {
                state.providers.insert(os.provider.clone(), os.clone());
            }
        }
        validate_state_struct(state, &config.data_dir)?;

        if save_state_file && state_path.exists() {
            had_state = true;
            state_backup = Some(fs::read(&state_path)?);
        }
        readme_backup = Some(existing_readme);

        let history_dir = config.data_dir.join("history");
        for item in pending_history {
            let date: String = item.state.last_run_at.chars().take(10).collect();
            let snapshot_path = history_dir.join(format!("{}-{date}.json", item.state.provider));
            let prev_bytes = if snapshot_path.exists() {
                Some(fs::read(&snapshot_path)?)
            } else {
                None
            };
            history_backups.push((snapshot_path, prev_bytes));
        }

        // Commit phase: state -> in-place atomic public/ -> README -> history (prune last).
        if save_state_file {
            save_state(&config.data_dir, state)?;
            state_written = true;
        }
        let mut handle = commit_public_directory(&stage_dir, &config.public_dir)?;
        let readme_res = write_text_atomic(&config.readme_path, &next_readme);
        if let Err(err) = readme_res {
            public_handle = Some(handle);
            return Err(err);
        }
        readme_written = true;

        let mut history_paths = Vec::new();
        let mut prune_dates = Vec::new();
        for item in pending_history {
            match write_history_snapshot(&config.data_dir, &item.state, &item.new_events) {
                Ok((hp, date)) => {
                    history_paths.push(hp);
                    prune_dates.push(date);
                }
                Err(err) => {
                    public_handle = Some(handle);
                    return Err(err);
                }
            }
        }
        for date in prune_dates {
            if let Err(err) = prune_history(&history_dir, &date, config.history_retention_days) {
                eprintln!("Warning: failed to prune old history snapshots: {err}");
            }
        }

        handle.finalize()?;

        println!("\nArtifacts updated (staged, validated, and committed atomically):");
        for file_path in &emitted {
            let rel = file_path
                .strip_prefix(&stage_dir)
                .map(|r| config.public_dir.join(r))
                .unwrap_or_else(|_| file_path.clone());
            println!("  - {}", rel.display());
        }
        println!("  - {}", config.readme_path.display());
        for hp in &history_paths {
            println!("  - {}", hp.display());
        }
        Ok(())
    })();

    if let Err(err) = run_result {
        for (hp, prev_bytes) in history_backups.iter().rev() {
            match prev_bytes {
                Some(bytes) => {
                    let _ = write_bytes_atomic(hp, bytes);
                }
                None => {
                    let _ = fs::remove_file(hp);
                }
            }
        }
        if readme_written {
            if let Some(ref backup) = readme_backup {
                let _ = write_text_atomic(&config.readme_path, backup);
            }
        }
        if let Some(mut handle) = public_handle {
            let _ = handle.rollback();
        }
        if state_written {
            if had_state {
                if let Some(ref bytes) = state_backup {
                    let _ = write_bytes_atomic(&state_path, bytes);
                }
            } else {
                let _ = fs::remove_file(&state_path);
            }
        }
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(err);
    }

    Ok(())
}

async fn apply_probes(
    adapter: &dyn ProviderAdapter,
    provider_state: &mut ProviderState,
    catalog_by_id: &HashMap<String, NormalizedCatalogEntry>,
    config: &RadarConfig,
    api_key: &str,
    base_url: &str,
    now_iso: &str,
) -> Result<Vec<String>> {
    if api_key.is_empty() {
        println!(
            "  {} is not set — skipping live probes for {} (discovery-only fallback).",
            adapter.api_key_env(),
            adapter.name()
        );
        provider_state.profiles = Some(compute_profiles(
            &provider_state.active_models,
            &provider_state.revoked,
            provider_state.profiles.as_ref(),
            &ComputeProfilesOptions {
                allow_stealth_in_coding: config.allow_stealth_in_coding,
                allow_train_on_prompts_in_coding: config.allow_train_on_prompts_in_coding,
                now_iso: Some(now_iso.to_string()),
                max_probe_age_hours: None,
            },
        ));
        return Ok(Vec::new());
    }

    let mut client_opts = ProbeClientOptions::new(base_url, api_key);
    client_opts.timeout_ms = config.probe_timeout_ms;
    client_opts.prefer_x_api_key = adapter.prefer_x_api_key_on_chat();
    let client = ProbeClient::new(client_opts)?;

    println!(
        "  Running double-gated live probes for {} (concurrency={}, timeout={}ms, skipFreshHours={}, maxRequests={})...",
        adapter.name(),
        config.probe_concurrency,
        config.probe_timeout_ms,
        config.probe_fresh_hours,
        config.probe_max_requests
    );

    let run = run_live_probes(RunProbesOptions {
        client: &client,
        state: provider_state,
        catalog_by_id,
        now_iso,
        concurrency: Some(config.probe_concurrency as f64),
        skip_fresh_hours: config.probe_fresh_hours,
        only_model_ids: &config.probe_models,
        max_requests: Some(config.probe_max_requests as f64),
        max_duration_ms: Some(config.probe_max_duration_ms as f64),
    })
    .await?;

    if run.aborted {
        eprintln!(
            "  [abort] {}",
            run.abort_reason
                .as_deref()
                .unwrap_or("provider sweep aborted")
        );
    }
    for item in &run.skipped {
        println!("    - [skip] {}: {}", item.id, item.reason);
    }

    let mut probed_ids = Vec::new();
    for (id, snapshot) in run.snapshots {
        let Some(model) = provider_state.active_models.get_mut(&id) else {
            continue;
        };
        if run.incomplete_ids.contains(&id) {
            println!(
                "    - [incomplete] {id}: keeping prior snapshot and health unchanged (sweep abort, budget cap, or auth/billing error)."
            );
            continue;
        }
        let next_health = record_probe_sample(
            model.tool_only,
            model.health.as_ref(),
            &snapshot,
            Some(now_iso),
        );
        model.probes = Some(snapshot);
        model.health = Some(next_health);
        probed_ids.push(id);
    }

    provider_state.profiles = Some(compute_profiles(
        &provider_state.active_models,
        &provider_state.revoked,
        provider_state.profiles.as_ref(),
        &ComputeProfilesOptions {
            allow_stealth_in_coding: config.allow_stealth_in_coding,
            allow_train_on_prompts_in_coding: config.allow_train_on_prompts_in_coding,
            now_iso: Some(now_iso.to_string()),
            max_probe_age_hours: None,
        },
    ));
    print_probe_summary(provider_state, &probed_ids);
    print_profiles(provider_state);
    Ok(probed_ids)
}

pub async fn execute_command(command: RadarCommand, config: &RadarConfig) -> Result<()> {
    if command == RadarCommand::Serve {
        return serve_dashboard(&config.public_dir, &config.serve_host, config.serve_port).await;
    }

    if command == RadarCommand::Validate {
        validate_published_outputs(&config.public_dir)?;
        return Ok(());
    }

    // Serialize mutating runs on disk (skip creating lock file during --dry-run or read-only diff).
    let _lock_guard = if !config.dry_run
        && matches!(
            command,
            RadarCommand::Discover | RadarCommand::Probe | RadarCommand::Run | RadarCommand::Build
        ) {
        Some(acquire_state_lock(&config.data_dir)?)
    } else {
        None
    };

    let mut state = load_state(&config.data_dir)?;
    let overrides = load_overrides(&config.data_dir)?;
    let tracked_consumers = load_tracked_consumers(&config.data_dir)?;
    let run_now_iso = config.as_of_iso.clone().unwrap_or_else(now_iso_utc);

    let guard_options = CatalogGuardOptions {
        min_catalog_ratio: config.min_catalog_ratio,
        min_free_ratio: config.min_free_ratio,
        min_free_count: config.min_free_count,
        min_cumulative_free_ratio: config.min_cumulative_free_ratio,
        allow_free_collapse: config.allow_free_collapse,
        unsafe_disable_catalog_guard: config.unsafe_disable_catalog_guard,
    };

    if matches!(command, RadarCommand::Discover | RadarCommand::Run) {
        let mut pending_history: Vec<PendingHistory> = Vec::new();

        for &provider_name in &config.providers {
            let adapter = get_adapter(provider_name);
            let (base_url, api_key) = provider_credentials(provider_name, config);
            let models_url = format!("{}/models", base_url.trim_end_matches('/'));
            println!(
                "\nFetching {} catalog: {}",
                adapter.name(),
                strip_url_sensitive_parts(&models_url)
            );
            let catalog = adapter
                .fetch_catalog(AdapterFetchOptions {
                    base_url,
                    api_key,
                    timeout_ms: config.fetch_timeout_ms,
                })
                .await?;

            let previous = state.providers.get(provider_name.as_str());
            let now_iso = config.as_of_iso.clone().unwrap_or_else(now_iso_utc);
            let reconciled = reconcile_catalog(ReconcileInput {
                catalog: &catalog,
                previous_state: previous,
                overrides: &overrides,
                now_iso: &now_iso,
                guard: guard_options.clone(),
                max_events: config.max_events,
                tombstone_retention_days: config.tombstone_retention_days,
            })?;
            let mut next_provider_state = reconciled.state;
            let new_events = reconciled.new_events;

            let catalog_by_id: HashMap<String, NormalizedCatalogEntry> = catalog
                .entries
                .into_iter()
                .map(|e| (e.id.clone(), e))
                .collect();
            let active_count = next_provider_state.active_models.len();
            let revoked_count = next_provider_state.revoked.len();
            let pricing_fallback_count = next_provider_state
                .active_models
                .values()
                .filter(|m| m.free_source == crate::types::FreeSource::Pricing)
                .count();

            println!(
                "Catalog ({provider_name}): {} total | {active_count} free active | {revoked_count} revoked tombstones | {pricing_fallback_count} pricing-fallback",
                catalog_by_id.len()
            );
            print_events(&format!("New events ({provider_name})"), &new_events);

            if command == RadarCommand::Run && !config.dry_run {
                apply_probes(
                    adapter,
                    &mut next_provider_state,
                    &catalog_by_id,
                    config,
                    api_key,
                    base_url,
                    &now_iso,
                )
                .await?;
            } else {
                if command == RadarCommand::Run && config.dry_run {
                    println!(
                        "  Dry run enabled — skipping live probes for {}.",
                        adapter.name()
                    );
                }
                next_provider_state.profiles = Some(compute_profiles(
                    &next_provider_state.active_models,
                    &next_provider_state.revoked,
                    next_provider_state.profiles.as_ref(),
                    &ComputeProfilesOptions {
                        allow_stealth_in_coding: config.allow_stealth_in_coding,
                        allow_train_on_prompts_in_coding: config.allow_train_on_prompts_in_coding,
                        now_iso: Some(now_iso.clone()),
                        max_probe_age_hours: None,
                    },
                ));
            }

            let drift_reports = compute_consumer_drift(
                &tracked_consumers.consumers,
                &next_provider_state,
                Some(&catalog_by_id),
            );
            print_consumer_drift(&drift_reports);

            pending_history.push(PendingHistory {
                state: next_provider_state.clone(),
                new_events,
            });
            state
                .providers
                .insert(provider_name.as_str().to_string(), next_provider_state);
        }

        if config.dry_run {
            println!("\nDry run enabled — no probes executed and no files written.");
            return Ok(());
        }

        let persisted = all_persisted_states(&state);
        commit_all_artifacts(
            config,
            &mut state,
            true,
            true,
            &persisted,
            &pending_history,
            &run_now_iso,
        )?;
        return Ok(());
    }

    if command == RadarCommand::Probe {
        if config.dry_run {
            println!("Dry run enabled — skipping live probes and all file writes.");
            return Ok(());
        }

        let mut any_probed = false;
        let mut pending_history: Vec<PendingHistory> = Vec::new();

        for &provider_name in &config.providers {
            let adapter = get_adapter(provider_name);
            let (base_url, api_key) = provider_credentials(provider_name, config);
            if api_key.is_empty() {
                println!(
                    "{} is not set — skipping live probes for {} (discovery-only fallback).",
                    adapter.api_key_env(),
                    provider_name
                );
                continue;
            }
            let previous = state.providers.get(provider_name.as_str());
            let models_url = format!("{}/models", base_url.trim_end_matches('/'));
            println!(
                "Fetching live {} catalog for cost gate: {}",
                adapter.name(),
                strip_url_sensitive_parts(&models_url)
            );
            let catalog = adapter
                .fetch_catalog(AdapterFetchOptions {
                    base_url,
                    api_key,
                    timeout_ms: config.fetch_timeout_ms,
                })
                .await?;
            let now_iso = config.as_of_iso.clone().unwrap_or_else(now_iso_utc);
            let reconciled = reconcile_catalog(ReconcileInput {
                catalog: &catalog,
                previous_state: previous,
                overrides: &overrides,
                now_iso: &now_iso,
                guard: guard_options.clone(),
                max_events: config.max_events,
                tombstone_retention_days: config.tombstone_retention_days,
            })?;
            let mut next_provider_state = reconciled.state;
            let new_events = reconciled.new_events;
            let catalog_by_id: HashMap<String, NormalizedCatalogEntry> = catalog
                .entries
                .into_iter()
                .map(|e| (e.id.clone(), e))
                .collect();
            apply_probes(
                adapter,
                &mut next_provider_state,
                &catalog_by_id,
                config,
                api_key,
                base_url,
                &now_iso,
            )
            .await?;

            pending_history.push(PendingHistory {
                state: next_provider_state.clone(),
                new_events,
            });
            state
                .providers
                .insert(provider_name.as_str().to_string(), next_provider_state);
            any_probed = true;
        }

        if !any_probed {
            return Ok(());
        }

        let persisted = all_persisted_states(&state);
        commit_all_artifacts(
            config,
            &mut state,
            true,
            true,
            &persisted,
            &pending_history,
            &run_now_iso,
        )?;
        return Ok(());
    }

    let mut configured_states: Vec<ProviderState> = config
        .providers
        .iter()
        .filter_map(|p| state.providers.get(p.as_str()).cloned())
        .collect();

    if configured_states.is_empty() {
        let names: Vec<&str> = config.providers.iter().map(|p| p.as_str()).collect();
        bail!(
            r#"No persisted provider state found for [{}] in {}/state.json. Run "free-llm-radar discover" first."#,
            names.join(", "),
            config.data_dir.display()
        );
    }

    if command == RadarCommand::Diff {
        configured_states.sort_by(|a, b| locale_cmp(&a.provider, &b.provider));
        for ps in &configured_states {
            println!(
                "\n{} snapshot: {} ({} catalog total, {} free active, {} revoked)",
                ps.provider,
                ps.last_run_at,
                ps.last_catalog_count,
                ps.active_models.len(),
                ps.revoked.len()
            );
            let slice_len = ps.events.len().min(20);
            print_events("Recent events", &ps.events[..slice_len]);
            print_profiles(ps);
            print_consumer_drift(&compute_consumer_drift(
                &tracked_consumers.consumers,
                ps,
                None,
            ));
        }
        return Ok(());
    }

    // command == RadarCommand::Build
    let mut total_reclassified = 0usize;
    let mut state_needs_save = false;
    let persisted_states = all_persisted_states(&state);
    let mut rebuilt_states = Vec::with_capacity(persisted_states.len());
    for ps in &persisted_states {
        let (mut reclassified, changed) = reclassify_provider_state(ps, &overrides);
        total_reclassified += changed;
        let prev_profiles_json = serde_json::to_string(&ps.profiles)?;
        reclassified.profiles = Some(compute_profiles(
            &reclassified.active_models,
            &reclassified.revoked,
            reclassified.profiles.as_ref(),
            &ComputeProfilesOptions {
                allow_stealth_in_coding: config.allow_stealth_in_coding,
                allow_train_on_prompts_in_coding: config.allow_train_on_prompts_in_coding,
                now_iso: Some(run_now_iso.clone()),
                max_probe_age_hours: None,
            },
        ));
        if serde_json::to_string(&reclassified.profiles)? != prev_profiles_json {
            state_needs_save = true;
        }
        state
            .providers
            .insert(reclassified.provider.clone(), reclassified.clone());
        rebuilt_states.push(reclassified);
    }

    if total_reclassified > 0 {
        println!("Reclassified {total_reclassified} persisted model(s) under current rules.");
    }
    if config.dry_run {
        println!("Dry run enabled — no files written.");
        return Ok(());
    }

    commit_all_artifacts(
        config,
        &mut state,
        total_reclassified > 0 || state_needs_save,
        false,
        &rebuilt_states,
        &[],
        &run_now_iso,
    )?;
    Ok(())
}
