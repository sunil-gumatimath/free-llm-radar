use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use anyhow::{bail, Result};
use regex::Regex;

use crate::profiles::empty_profiles;
use crate::state::write_text_atomic;
use crate::types::{locale_cmp, ActiveModelState, ProbeOutcome, ProviderState, RevokedEntry};

pub const README_START_MARKER: &str = "<!-- RADAR:TABLE:START -->";
pub const README_END_MARKER: &str = "<!-- RADAR:TABLE:END -->";

static LINEBREAK_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\r\n]+").unwrap());

fn format_tokens(value: Option<u64>) -> String {
    let Some(v) = value else {
        return "—".to_string();
    };
    if v >= 1_000_000 {
        let m = (v as f64) / 1_000_000.0;
        if m.fract() == 0.0 {
            format!("{}M", m as u64)
        } else {
            format!("{m:.1}M")
        }
    } else if v >= 1_000 {
        format!("{}K", ((v as f64) / 1_000.0).round() as u64)
    } else {
        v.to_string()
    }
}

fn format_probe(outcome: Option<&ProbeOutcome>) -> &'static str {
    match outcome {
        None => "—",
        Some(o) if o.skipped == Some(true) => "—",
        Some(o) if o.ok => "ok",
        Some(_) => "fail",
    }
}

fn format_rate(rate: Option<f64>) -> String {
    match rate {
        None => "—".to_string(),
        Some(r) => format!("{}%", (r * 100.0).round() as i64),
    }
}

fn format_latency(ms: Option<u64>) -> String {
    match ms {
        None => "—".to_string(),
        Some(v) => format!("{v}ms"),
    }
}

fn escape_cell(value: &str) -> String {
    let piped = value.replace('|', "\\|");
    LINEBREAK_RE.replace_all(&piped, " ").trim().to_string()
}

/// CommonMark-safe inline code span that cannot be broken by backticks in IDs.
fn inline_code(value: &str) -> String {
    let clean = LINEBREAK_RE.replace_all(value, " ");
    let mut max_run = 0usize;
    let mut curr_run = 0usize;
    for ch in clean.chars() {
        if ch == '`' {
            curr_run += 1;
            if curr_run > max_run {
                max_run = curr_run;
            }
        } else {
            curr_run = 0;
        }
    }
    let fence = "`".repeat(max_run + 1);
    let needs_pad = clean.starts_with('`') || clean.ends_with('`');
    if needs_pad {
        format!("{fence} {clean} {fence}")
    } else {
        format!("{fence}{clean}{fence}")
    }
}

fn display_provider_name(provider: &str) -> &str {
    match provider {
        "kilo" => "Kilo",
        "openrouter" => "OpenRouter",
        other => other,
    }
}

pub fn render_readme_section(state: &ProviderState) -> String {
    let mut active: Vec<&ActiveModelState> = state.active_models.values().collect();
    active.sort_by(|a, b| locale_cmp(&a.id, &b.id));

    let mut revoked: Vec<&RevokedEntry> = state.revoked.values().collect();
    revoked.sort_by(|a, b| {
        locale_cmp(&b.detected_at, &a.detected_at).then_with(|| locale_cmp(&a.id, &b.id))
    });

    let fallback_profiles = empty_profiles();
    let profiles = state.profiles.as_ref().unwrap_or(&fallback_profiles);
    let label = display_provider_name(&state.provider);

    let mut lines: Vec<String> = vec![
        format!("### Active Free Models ({label})"),
        String::new(),
        format!(
            "Last discovered: **{}** | Catalog total: **{}** | Free active: **{}** | Revoked tombstones: **{}**",
            state.last_run_at,
            state.last_catalog_count,
            active.len(),
            revoked.len()
        ),
        String::new(),
        "| Model ID | Kind | Privacy | Context | Max Out | Chat | Tools | No-Reason | JSON | Math | 7d OK | p50 | Notes |".to_string(),
        "| --- | --- | --- | ---: | ---: | :---: | :---: | :---: | :---: | :---: | ---: | ---: | --- |".to_string(),
    ];

    for model in &active {
        let mut notes: Vec<&str> = Vec::new();
        if model.tool_only {
            notes.push("tool-only");
        }
        if model.advertised.may_train_on_your_prompts == Some(true) {
            notes.push("may train on prompts");
        }
        if let Some(ref n) = model.notes {
            if !n.is_empty() {
                notes.push(n.as_str());
            }
        }
        let notes_joined = if notes.is_empty() {
            "—".to_string()
        } else {
            notes.join("; ")
        };

        let probes = model.probes.as_ref();
        lines.push(format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            inline_code(&escape_cell(&model.id)),
            model.kind,
            model.privacy_tier,
            format_tokens(model.context_length),
            format_tokens(model.max_output),
            format_probe(probes.map(|p| &p.chat_text)),
            format_probe(probes.map(|p| &p.tool_call)),
            format_probe(probes.map(|p| &p.reasoning_disableable.base)),
            format_probe(probes.map(|p| &p.json_extraction)),
            format_probe(probes.map(|p| &p.finance_math)),
            format_rate(model.health.as_ref().and_then(|h| h.success_rate_7d)),
            format_latency(model.health.as_ref().and_then(|h| h.latency_p50_ms)),
            escape_cell(&notes_joined)
        ));
    }

    let has_profiles = !profiles.coding_agent.is_empty()
        || !profiles.finance_json.is_empty()
        || !profiles.fast_chat.is_empty();
    if has_profiles {
        lines.push(String::new());
        lines.push(format!("#### Probe-Verified Profiles ({label})"));
        lines.push(String::new());
        let fmt_list = |ids: &[String]| -> String {
            if ids.is_empty() {
                "—".to_string()
            } else {
                ids.iter()
                    .map(|id| inline_code(&escape_cell(id)))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        };
        lines.push(format!(
            "- **coding-agent:** {}",
            fmt_list(&profiles.coding_agent)
        ));
        lines.push(format!(
            "- **finance-json:** {}",
            fmt_list(&profiles.finance_json)
        ));
        lines.push(format!(
            "- **fast-chat:** {}",
            fmt_list(&profiles.fast_chat)
        ));
    }

    if !revoked.is_empty() {
        lines.push(String::new());
        lines.push(format!("#### Revoked Tombstones ({label})"));
        lines.push(String::new());
        lines.push("| Model ID | Reason | Detected | Free Suffix Trap | Note |".to_string());
        lines.push("| --- | --- | --- | :---: | --- |".to_string());
        for entry in revoked {
            let detected_date: String = entry.detected_at.chars().take(10).collect();
            lines.push(format!(
                "| {} | {} | {} | {} | {} |",
                inline_code(&escape_cell(&entry.id)),
                entry.reason,
                detected_date,
                if entry.looks_free_by_suffix {
                    "yes"
                } else {
                    "no"
                },
                escape_cell(entry.note.as_deref().unwrap_or("—"))
            ));
        }
    }

    lines.join("\n")
}

pub fn render_multi_provider_readme_section(states: &[ProviderState]) -> String {
    let mut sorted: Vec<&ProviderState> = states.iter().collect();
    sorted.sort_by(|a, b| locale_cmp(&a.provider, &b.provider));
    sorted
        .into_iter()
        .map(render_readme_section)
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub fn replace_readme_section(readme_content: &str, section: &str) -> Result<String> {
    let Some(start_idx) = readme_content.find(README_START_MARKER) else {
        bail!("README is missing valid {README_START_MARKER} ... {README_END_MARKER} markers.");
    };
    let Some(end_idx) = readme_content.find(README_END_MARKER) else {
        bail!("README is missing valid {README_START_MARKER} ... {README_END_MARKER} markers.");
    };
    if end_idx <= start_idx {
        bail!("README is missing valid {README_START_MARKER} ... {README_END_MARKER} markers.");
    }
    let before = &readme_content[..start_idx + README_START_MARKER.len()];
    let after = &readme_content[end_idx..];
    Ok(format!("{before}\n{section}\n{after}"))
}

pub fn update_readme_table(readme_path: &Path, states: &[ProviderState]) -> Result<()> {
    let existing = fs::read_to_string(readme_path)?;
    let section = render_multi_provider_readme_section(states);
    let updated = replace_readme_section(&existing, &section)?;
    write_text_atomic(readme_path, &updated)
}
