use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::render::rss::escape_xml;
use crate::state::{assert_safe_provider_name, write_json_atomic, write_text_atomic};
use crate::types::{AllProvidersOutput, BadgeEndpoint};

fn approx_text_width(text: &str) -> u32 {
    let width = ((text.chars().count() as f64) * 6.8 + 14.0).round() as u32;
    width.max(40)
}

pub fn render_badge_svg(label: &str, message: &str, color: &str) -> String {
    let left_width = approx_text_width(label);
    let right_width = approx_text_width(message);
    let total_width = left_width + right_width;
    let left_x = format!("{:.1}", (left_width as f64) / 2.0);
    let right_x = format!("{:.1}", (left_width as f64) + (right_width as f64) / 2.0);
    let full_title = format!("{label}: {message}");

    let lines = [
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{total_width}" height="20" role="img" aria-label="{}">"#,
            escape_xml(&full_title)
        ),
        format!("\t<title>{}</title>", escape_xml(&full_title)),
        format!(
            r##"	<clipPath id="r"><rect width="{total_width}" height="20" rx="4" fill="#fff"/></clipPath>"##
        ),
        r#"	<g clip-path="url(#r)">"#.to_string(),
        format!(r##"		<rect width="{left_width}" height="20" fill="#1f2937"/>"##),
        format!(
            r#"		<rect x="{left_width}" width="{right_width}" height="20" fill="{}"/>"#,
            escape_xml(color)
        ),
        "\t</g>".to_string(),
        r##"	<g fill="#fff" text-anchor="middle" font-family="Verdana,Geneva,DejaVu Sans,sans-serif" font-size="11">"##.to_string(),
        format!(
            r#"		<text x="{left_x}" y="14">{}</text>"#,
            escape_xml(label)
        ),
        format!(
            r#"		<text x="{right_x}" y="14" font-weight="600">{}</text>"#,
            escape_xml(message)
        ),
        "\t</g>".to_string(),
        "</svg>".to_string(),
        String::new(),
    ];
    lines.join("\n")
}

pub fn build_badge_endpoint(label: &str, free_count: usize) -> BadgeEndpoint {
    BadgeEndpoint {
        schema_version: 1,
        label: label.to_string(),
        message: format!("{free_count} free"),
        color: if free_count > 0 {
            "brightgreen".to_string()
        } else {
            "red".to_string()
        },
    }
}

pub fn emit_badges(public_dir: &Path, all_output: &AllProvidersOutput) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    let unique_free = all_output.summary.unique_free_count.unwrap_or_else(|| {
        all_output
            .models
            .iter()
            .map(|m| m.model.id.as_str())
            .collect::<HashSet<_>>()
            .len()
    });
    let color = if unique_free > 0 {
        "#10b981"
    } else {
        "#ef4444"
    };

    let main_svg_path = public_dir.join("badge.svg");
    write_text_atomic(
        &main_svg_path,
        &render_badge_svg("free-llm-radar", &format!("{unique_free} free"), color),
    )?;
    paths.push(main_svg_path);

    let endpoint_path = public_dir.join("badge.json");
    write_json_atomic(
        &endpoint_path,
        &build_badge_endpoint("free-llm-radar", unique_free),
    )?;
    paths.push(endpoint_path);

    for (provider, data) in &all_output.providers {
        assert_safe_provider_name(provider)?;
        let count = data.models.len();
        let p_path = public_dir.join(format!("badge-{provider}.svg"));
        write_text_atomic(
            &p_path,
            &render_badge_svg(
                &format!("{provider} free"),
                &format!("{count} models"),
                if count > 0 { "#10b981" } else { "#ef4444" },
            ),
        )?;
        paths.push(p_path);
    }

    Ok(paths)
}
