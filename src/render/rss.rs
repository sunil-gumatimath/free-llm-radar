use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::state::write_text_atomic;
use crate::types::{
    format_utc_http_date, locale_cmp, now_iso_utc, ChangeEvent, ChangeEventKind, ProviderState,
};

pub fn escape_xml(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        let code = ch as u32;
        // Strip XML 1.0 illegal control characters and non-characters.
        if (code <= 0x08)
            || code == 0x0B
            || code == 0x0C
            || (0x0E..=0x1F).contains(&code)
            || code == 0xFFFE
            || code == 0xFFFF
        {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn event_title(event: &ChangeEvent) -> String {
    let tag = match event.kind {
        ChangeEventKind::Added => "[ADDED]",
        ChangeEventKind::Reinstated => "[REINSTATED]",
        ChangeEventKind::FlippedPaid => "[FLIPPED PAID]",
        ChangeEventKind::Removed => "[REMOVED]",
        ChangeEventKind::CapabilityChanged => "[CAPABILITY]",
        ChangeEventKind::PrivacyChanged => "[PRIVACY]",
    };
    format!("{tag} {}", event.qualified_id)
}

fn encode_uri_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        let unreserved = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if unreserved {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub struct RenderRssOptions<'a> {
    pub site_url: &'a str,
    pub title: Option<&'a str>,
    pub description: Option<&'a str>,
    pub max_items: usize,
}

impl<'a> RenderRssOptions<'a> {
    pub fn new(site_url: &'a str) -> Self {
        Self {
            site_url,
            title: None,
            description: None,
            max_items: 50,
        }
    }
}

pub fn render_events_rss_feed(
    events: &[ChangeEvent],
    last_build_iso: &str,
    options: &RenderRssOptions<'_>,
) -> String {
    let site_url = options.site_url.trim_end_matches('/');
    let feed_url = format!("{site_url}/feed.xml");
    let title = options
        .title
        .unwrap_or("free-llm-radar — Free LLM Catalog Changelog");
    let description = options.description.unwrap_or(
        "Automated discovery changelog for free LLM models, revocations, capability drift, and privacy changes.",
    );
    let last_build_date = format_utc_http_date(last_build_iso);

    let mut sorted_events: Vec<&ChangeEvent> = events.iter().collect();
    sorted_events.sort_by(|a, b| {
        locale_cmp(&b.detected_at, &a.detected_at).then_with(|| locale_cmp(&a.id, &b.id))
    });

    let mut lines = vec![
        r#"<?xml version="1.0" encoding="UTF-8"?>"#.to_string(),
        r#"<rss version="2.0" xmlns:atom="http://www.w3.org/2005/Atom">"#.to_string(),
        "\t<channel>".to_string(),
        format!("\t\t<title>{}</title>", escape_xml(title)),
        format!("\t\t<link>{}</link>", escape_xml(site_url)),
        format!("\t\t<description>{}</description>", escape_xml(description)),
        format!(
            "\t\t<lastBuildDate>{}</lastBuildDate>",
            escape_xml(&last_build_date)
        ),
        format!(
            r#"		<atom:link href="{}" rel="self" type="application/rss+xml" />"#,
            escape_xml(&feed_url)
        ),
    ];

    for event in sorted_events.into_iter().take(options.max_items) {
        let pub_date = format_utc_http_date(&event.detected_at);
        let link = format!(
            "{site_url}/v1/{}.json",
            encode_uri_component(&event.provider)
        );
        lines.push("\t\t<item>".to_string());
        lines.push(format!(
            "\t\t\t<title>{}</title>",
            escape_xml(&event_title(event))
        ));
        lines.push(format!("\t\t\t<link>{}</link>", escape_xml(&link)));
        lines.push(format!(
            r#"			<guid isPermaLink="false">{}</guid>"#,
            escape_xml(&event.id)
        ));
        lines.push(format!(
            "\t\t\t<pubDate>{}</pubDate>",
            escape_xml(&pub_date)
        ));
        lines.push(format!(
            "\t\t\t<category>{}</category>",
            escape_xml(event.kind.as_str())
        ));
        lines.push(format!(
            "\t\t\t<description>{}</description>",
            escape_xml(&event.summary)
        ));
        lines.push("\t\t</item>".to_string());
    }

    lines.push("\t</channel>".to_string());
    lines.push("</rss>".to_string());
    lines.push(String::new());
    lines.join("\n")
}

pub fn render_rss_feed(state: &ProviderState, options: &RenderRssOptions<'_>) -> String {
    render_events_rss_feed(&state.events, &state.last_run_at, options)
}

pub fn emit_rss_feed(
    public_dir: &Path,
    states: &[ProviderState],
    options: &RenderRssOptions<'_>,
) -> Result<PathBuf> {
    let mut all_events = Vec::new();
    let mut latest_iso = states
        .first()
        .map(|s| s.last_run_at.clone())
        .unwrap_or_else(now_iso_utc);
    for s in states {
        all_events.extend(s.events.iter().cloned());
        if s.last_run_at > latest_iso {
            latest_iso = s.last_run_at.clone();
        }
    }
    let file_path = public_dir.join("feed.xml");
    write_text_atomic(
        &file_path,
        &render_events_rss_feed(&all_events, &latest_iso, options),
    )?;
    Ok(file_path)
}
