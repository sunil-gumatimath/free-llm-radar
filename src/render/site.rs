use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::render::rss::escape_xml;
use crate::state::{assert_safe_provider_name, write_text_atomic};
use crate::types::AllProvidersOutput;

fn safe_json_for_script_tag(value: &AllProvidersOutput) -> Result<String> {
    let raw = serde_json::to_string(value)?;
    Ok(raw
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029"))
}

pub fn render_status_page(data: &AllProvidersOutput) -> Result<String> {
    let embedded_json = safe_json_for_script_tag(data)?;
    let mut provider_names: Vec<&String> = data.providers.keys().collect();
    provider_names.sort();

    let mut provider_links = Vec::with_capacity(provider_names.len());
    let mut provider_options = Vec::with_capacity(provider_names.len());
    for p in provider_names {
        assert_safe_provider_name(p)?;
        let esc = escape_xml(p);
        provider_links.push(format!(r#"<a href="v1/{esc}.json">{esc}.json</a>"#));
        provider_options.push(format!(r#"<option value="{esc}">{esc}</option>"#));
    }

    let provider_links_html = provider_links.join("\n\t\t\t\t");
    let provider_options_html = provider_options.join("");

    let html = format!(
        r##"<!doctype html>
<html lang="en">
<head>
	<meta charset="utf-8">
	<meta name="viewport" content="width=device-width, initial-scale=1">
	<title>free-llm-radar — Free LLM Status</title>
	<link rel="icon" type="image/svg+xml" href="favicon.svg">
	<script>
		(() => {{
			let t = null;
			try {{
				const saved = localStorage.getItem("radar-theme");
				if (saved === "light" || saved === "dark") t = saved;
			}} catch (_) {{}}
			if (!t) {{
				t = window.matchMedia && window.matchMedia("(prefers-color-scheme: light)").matches ? "light" : "dark";
			}}
			document.documentElement.dataset.theme = t;
		}})();
	</script>
	<style>
		@font-face {{
			font-family: "Paper Mono";
			src: url("fonts/PaperMono-Variable.woff2") format("woff2");
			font-weight: 100 800;
			font-style: normal;
			font-display: swap;
		}}
		:root,
		:root[data-theme="dark"] {{
			color-scheme: dark;
			--bg: #0b0f17;
			--panel: #111827;
			--surface: #0f172a;
			--border: #1f2937;
			--input-border: #334155;
			--text: #e5e7eb;
			--muted: #9ca3af;
			--accent: #10b981;
			--warn: #f59e0b;
			--danger: #ef4444;
			--info: #38bdf8;
			--ok-bg: rgba(16,185,129,.16);
			--ok-fg: #6ee7b7;
			--warn-bg: rgba(245,158,11,.18);
			--warn-fg: #fcd34d;
			--warn-border: rgba(245,158,11,.45);
			--danger-bg: rgba(239,68,68,.18);
			--danger-fg: #fca5a5;
			--info-bg: rgba(56,189,248,.16);
			--info-fg: #7dd3fc;
			--muted-bg: #1f2937;
			--muted-fg: #9ca3af;
			--font-mono: "Paper Mono", ui-monospace, SFMono-Regular, Menlo, monospace;
		}}
		:root[data-theme="light"] {{
			color-scheme: light;
			--bg: #f8fafc;
			--panel: #ffffff;
			--surface: #f1f5f9;
			--border: #e2e8f0;
			--input-border: #cbd5e1;
			--text: #0f172a;
			--muted: #475569;
			--accent: #059669;
			--warn: #b45309;
			--danger: #dc2626;
			--info: #0284c7;
			--ok-bg: rgba(16,185,129,.14);
			--ok-fg: #047857;
			--warn-bg: rgba(245,158,11,.16);
			--warn-fg: #92400e;
			--warn-border: rgba(217,119,6,.4);
			--danger-bg: rgba(239,68,68,.14);
			--danger-fg: #b91c1c;
			--info-bg: rgba(2,132,199,.12);
			--info-fg: #0369a1;
			--muted-bg: #e2e8f0;
			--muted-fg: #475569;
		}}
		* {{ box-sizing: border-box; }}
		body {{
			margin: 0;
			font-family: var(--font-mono);
			background: var(--bg);
			color: var(--text);
			line-height: 1.45;
		}}
		input, select, button {{ font-family: inherit; }}
		.wrap {{ max-width: 1320px; margin: 0 auto; padding: 24px 16px 48px; }}
		header {{ display: flex; flex-wrap: wrap; justify-content: space-between; align-items: center; gap: 12px; margin-bottom: 20px; }}
		.brand {{ display: inline-flex; align-items: center; gap: 10px; }}
		.brand-logo {{ width: 28px; height: 28px; display: block; flex-shrink: 0; }}
		h1 {{ font-size: 1.5rem; margin: 0; letter-spacing: -0.02em; }}
		.meta {{ display: flex; flex-wrap: wrap; align-items: center; gap: 4px 12px; color: var(--muted); font-size: 0.85rem; }}
		.meta a {{ color: var(--info); text-decoration: none; }}
		.meta a:hover {{ text-decoration: underline; }}
		.theme-toggle {{
			background: var(--panel); color: var(--text); border: 1px solid var(--input-border);
			border-radius: 6px; padding: 4px 10px; font-size: 0.8rem; cursor: pointer;
		}}
		.theme-toggle:hover {{ border-color: var(--info); color: var(--info); }}
		.kpis {{ display: grid; grid-template-columns: repeat(auto-fit, minmax(160px, 1fr)); gap: 12px; margin-bottom: 20px; }}
		.kpi {{ background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 14px 16px; }}
		.kpi .label {{ color: var(--muted); font-size: 0.78rem; text-transform: uppercase; letter-spacing: 0.04em; }}
		.kpi .value {{ font-size: 1.55rem; font-weight: 700; margin-top: 4px; }}
		.kpi .sub {{ color: var(--muted); font-size: 0.76rem; margin-top: 2px; }}
		.stale-banner {{
			background: var(--warn-bg); border: 1px solid var(--warn-border); color: var(--warn-fg);
			border-radius: 10px; padding: 10px 14px; margin-bottom: 16px; font-size: 0.85rem;
		}}
		.filters {{
			display: flex; flex-wrap: wrap; gap: 10px; align-items: center;
			background: var(--panel); border: 1px solid var(--border); border-radius: 10px;
			padding: 12px 14px; margin-bottom: 16px;
		}}
		.filters input[type="search"], .filters input[type="number"], .filters select {{
			background: var(--surface); color: var(--text); border: 1px solid var(--input-border);
			border-radius: 6px; padding: 6px 10px; font-size: 0.86rem;
		}}
		.filters input[type="search"] {{ min-width: 220px; flex: 1; }}
		.filters input[type="number"] {{ width: 125px; }}
		.chk {{ display: inline-flex; align-items: center; gap: 5px; font-size: 0.84rem; color: var(--muted); cursor: pointer; }}
		.table-wrap {{ background: var(--panel); border: 1px solid var(--border); border-radius: 10px; overflow-x: auto; margin-bottom: 24px; }}
		table {{ width: 100%; border-collapse: collapse; font-size: 0.84rem; }}
		th, td {{ text-align: left; padding: 9px 11px; border-bottom: 1px solid var(--border); white-space: nowrap; }}
		th {{ color: var(--muted); font-weight: 600; font-size: 0.76rem; text-transform: uppercase; letter-spacing: 0.04em; background: var(--surface); }}
		tr:last-child td {{ border-bottom: none; }}
		code {{ font-family: var(--font-mono); font-size: 0.81rem; }}
		.badge {{ display: inline-block; padding: 2px 7px; border-radius: 999px; font-size: 0.72rem; font-weight: 600; }}
		.b-ok {{ background: var(--ok-bg); color: var(--ok-fg); }}
		.b-warn {{ background: var(--warn-bg); color: var(--warn-fg); }}
		.b-danger {{ background: var(--danger-bg); color: var(--danger-fg); }}
		.b-info {{ background: var(--info-bg); color: var(--info-fg); }}
		.b-muted {{ background: var(--muted-bg); color: var(--muted-fg); }}
		h2 {{ font-size: 1.05rem; margin: 0 0 10px; }}
		.grid-2 {{ display: grid; grid-template-columns: repeat(auto-fit, minmax(360px, 1fr)); gap: 16px; }}
		.panel {{ background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 14px 16px; }}
		.timeline {{ list-style: none; margin: 0; padding: 0; max-height: 360px; overflow-y: auto; }}
		.timeline li {{ padding: 8px 0; border-bottom: 1px solid var(--border); font-size: 0.82rem; display: flex; flex-direction: column; gap: 2px; }}
		.timeline li:last-child {{ border-bottom: none; }}
		.muted {{ color: var(--muted); }}
	</style>
</head>
<body>
	<div class="wrap">
		<header>
			<div class="brand">
				<img id="brand-logo" class="brand-logo" src="logo.svg" alt="" width="28" height="28">
				<h1>free-llm-radar</h1>
			</div>
			<div class="meta">
				<span>Updated <span id="updated-at"></span></span>
				<a href="v1/all.json">all.json</a>
				{provider_links_html}
				<a href="feed.xml">RSS</a>
				<a href="badge.svg">Badge</a>
				<button id="theme-toggle" class="theme-toggle" type="button" aria-label="Toggle color theme" aria-pressed="false">Light</button>
			</div>
		</header>

		<div id="stale-banner" class="stale-banner" role="alert" hidden></div>

		<section class="kpis">
			<div class="kpi"><div class="label">Active Free</div><div class="value" id="kpi-active">0</div><div class="sub" id="kpi-unique"></div></div>
			<div class="kpi"><div class="label">Providers</div><div class="value" id="kpi-providers">0</div></div>
			<div class="kpi"><div class="label">Probe-Verified</div><div class="value" id="kpi-probed">0</div></div>
			<div class="kpi"><div class="label">Revoked Tombstones</div><div class="value" id="kpi-revoked">0</div></div>
		</section>

		<section class="filters">
			<input id="f-search" type="search" placeholder="Search model ID, name, provider, tags, notes…">
			<select id="f-provider" aria-label="Provider">
				<option value="all">All providers</option>
				{provider_options_html}
			</select>
			<select id="f-profile" aria-label="Profile">
				<option value="all">All profiles</option>
				<option value="coding-agent">coding-agent</option>
				<option value="finance-json">finance-json</option>
				<option value="fast-chat">fast-chat</option>
			</select>
			<select id="f-privacy" aria-label="Privacy tier">
				<option value="all">All privacy tiers</option>
				<option value="standard">standard</option>
				<option value="router">router</option>
				<option value="stealth">stealth</option>
				<option value="logged-upstream">logged-upstream</option>
			</select>
			<input id="f-max-lat" type="number" min="0" step="50" placeholder="Max p50 ms">
			<input id="f-min-up" type="number" min="0" max="100" step="5" placeholder="Min 7d %">
			<label class="chk"><input id="f-tools" type="checkbox"> Tools</label>
			<label class="chk"><input id="f-vision" type="checkbox"> Vision</label>
			<label class="chk"><input id="f-no-tool-only" type="checkbox"> Hide tool-only</label>
		</section>

		<div class="table-wrap">
			<table>
				<thead>
					<tr>
						<th>Provider</th>
						<th>Model ID</th>
						<th>Kind</th>
						<th>Privacy</th>
						<th>Ctx</th>
						<th>Out</th>
						<th>Tools</th>
						<th>Vision</th>
						<th>Probes</th>
						<th>7d OK</th>
						<th>p50</th>
						<th>Profiles</th>
					</tr>
				</thead>
				<tbody id="models-body"></tbody>
			</table>
		</div>

		<div class="grid-2">
			<section class="panel">
				<h2>Diff Timeline</h2>
				<ul class="timeline" id="timeline"></ul>
			</section>
			<section class="panel">
				<h2>Revoked Tombstones</h2>
				<div class="table-wrap" style="margin:0;border:none;">
					<table>
						<thead><tr><th>Provider</th><th>Model ID</th><th>Reason</th><th>Trap?</th><th>Detected</th></tr></thead>
						<tbody id="revoked-body"></tbody>
					</table>
				</div>
			</section>
		</div>
	</div>

	<script id="radar-data" type="application/json">{embedded_json}</script>
	<script>
		const DATA = JSON.parse(document.getElementById("radar-data").textContent);
		document.getElementById("updated-at").textContent = DATA.generatedAt;
		document.getElementById("kpi-active").textContent = DATA.summary.activeFreeCount;
		if (DATA.summary.uniqueFreeCount != null && DATA.summary.uniqueFreeCount !== DATA.summary.activeFreeCount) {{
			document.getElementById("kpi-unique").textContent = DATA.summary.uniqueFreeCount + " unique IDs";
		}}
		if (Array.isArray(DATA.staleProviders) && DATA.staleProviders.length > 0) {{
			const banner = document.getElementById("stale-banner");
			banner.textContent = "Stale provider snapshot(s): " + DATA.staleProviders.join(", ") + " (oldest: " + (DATA.oldestProviderAt || DATA.generatedAt) + ")";
			banner.hidden = false;
		}}
		document.getElementById("kpi-providers").textContent = DATA.summary.providerCount;
		document.getElementById("kpi-probed").textContent = DATA.summary.probeVerifiedCount;
		document.getElementById("kpi-revoked").textContent = DATA.summary.revokedCount;

		const fmtTok = (n) => {{
			if (n == null) return "—";
			if (n >= 1e6) {{
				const r = Math.round(n / 1e5) / 10;
				return Number.isInteger(r) ? r + "M" : r.toFixed(1) + "M";
			}}
			return n >= 1e3 ? Math.round(n / 1e3) + "K" : String(n);
		}};
		const esc = (s) => String(s ?? "").replace(/&/g,"&amp;").replace(/</g,"&lt;").replace(/>/g,"&gt;").replace(/"/g,"&quot;").replace(/'/g,"&#39;");
		const privacyClass = (p) => p === "standard" ? "b-ok" : p === "router" ? "b-info" : p === "stealth" ? "b-warn" : "b-danger";
		const eventClass = (k) => k === "added" || k === "reinstated" ? "b-ok" : k === "flipped_paid" || k === "removed" ? "b-danger" : "b-warn";

		function probeSummary(probes) {{
			if (!probes) return '<span class="badge b-muted">unprobed</span>';
			const p = (label, o) => {{
				if (!o || o.skipped) return "";
				return '<span class="badge ' + (o.ok ? "b-ok" : "b-danger") + '">' + label + "</span> ";
			}};
			return p("chat", probes.chatText) + p("tool", probes.toolCall) + p("noR", probes.reasoningDisableable) + p("json", probes.jsonExtraction) + p("math", probes.financeMath) + p("vis", probes.vision);
		}}

		function renderModels() {{
			const q = document.getElementById("f-search").value.trim().toLowerCase();
			const prov = document.getElementById("f-provider").value;
			const prof = document.getElementById("f-profile").value;
			const priv = document.getElementById("f-privacy").value;
			const toolsOnly = document.getElementById("f-tools").checked;
			const visionOnly = document.getElementById("f-vision").checked;
			const hideToolOnly = document.getElementById("f-no-tool-only").checked;
			const maxLatRaw = document.getElementById("f-max-lat").value;
			const maxLat = maxLatRaw === "" ? null : Number(maxLatRaw);
			const minUpRaw = document.getElementById("f-min-up").value;
			const minUp = minUpRaw === "" ? null : Number(minUpRaw) / 100;

			const filtered = DATA.models.filter((m) => {{
				if (prov !== "all" && m.provider !== prov) return false;
				if (prof !== "all" && !(m.profiles || []).includes(prof)) return false;
				if (priv !== "all" && m.privacyTier !== priv) return false;
				if (toolsOnly && !m.advertised.tools) return false;
				if (visionOnly && !m.advertised.vision) return false;
				if (hideToolOnly && m.toolOnly) return false;
				if (maxLat !== null && (m.health.latencyP50Ms == null || m.health.latencyP50Ms > maxLat)) return false;
				if (minUp !== null && (m.health.successRate7d == null || m.health.successRate7d < minUp)) return false;
				if (q) {{
					const hay = [m.provider, m.id, m.name || "", (m.tags || []).join(" "), m.notes || "", m.kind, m.privacyTier].join(" ").toLowerCase();
					if (!hay.includes(q)) return false;
				}}
				return true;
			}});

			const body = document.getElementById("models-body");
			if (filtered.length === 0) {{
				body.innerHTML = '<tr><td colspan="12" class="muted">No matching free models.</td></tr>';
				return;
			}}
			body.innerHTML = filtered.map((m) => {{
				const up = m.health.successRate7d == null ? "—" : Math.round(m.health.successRate7d * 100) + "%";
				const lat = m.health.latencyP50Ms == null ? "—" : m.health.latencyP50Ms + "ms";
				const profBadges = (m.profiles || []).map((p) => '<span class="badge b-info">' + esc(p) + '</span>').join(" ") || "—";
				return "<tr>"
					+ "<td>" + esc(m.provider) + "</td>"
					+ "<td><code>" + esc(m.id) + "</code>" + (m.toolOnly ? ' <span class="badge b-warn">tool-only</span>' : "") + "</td>"
					+ "<td>" + esc(m.kind) + "</td>"
					+ '<td><span class="badge ' + privacyClass(m.privacyTier) + '">' + esc(m.privacyTier) + "</span></td>"
					+ "<td>" + esc(fmtTok(m.contextLength)) + "</td>"
					+ "<td>" + esc(fmtTok(m.maxOutput)) + "</td>"
					+ "<td>" + (m.advertised.tools ? "yes" : "no") + "</td>"
					+ "<td>" + (m.advertised.vision ? "yes" : "no") + "</td>"
					+ "<td>" + probeSummary(m.probes) + "</td>"
					+ "<td>" + esc(up) + "</td>"
					+ "<td>" + esc(lat) + "</td>"
					+ "<td>" + profBadges + "</td>"
					+ "</tr>";
			}}).join("");
		}}

		function renderTimeline() {{
			const el = document.getElementById("timeline");
			if (!DATA.events.length) {{
				el.innerHTML = '<li class="muted">No events recorded yet.</li>';
				return;
			}}
			el.innerHTML = DATA.events.slice(0, 40).map((ev) =>
				'<li><div><span class="badge ' + eventClass(ev.kind) + '">' + esc(ev.kind) + '</span> '
				+ '<span class="muted">' + esc(ev.provider) + " · " + esc(ev.detectedAt.slice(0, 16).replace("T", " ")) + " UTC</span></div>"
				+ "<div>" + esc(ev.summary) + "</div></li>"
			).join("");
		}}

		function renderRevoked() {{
			const el = document.getElementById("revoked-body");
			if (!DATA.revoked.length) {{
				el.innerHTML = '<tr><td colspan="5" class="muted">No revoked tombstones.</td></tr>';
				return;
			}}
			el.innerHTML = DATA.revoked.map((r) =>
				"<tr><td>" + esc(r.provider) + "</td><td><code>" + esc(r.id) + "</code></td>"
				+ "<td>" + esc(r.reason) + "</td>"
				+ '<td>' + (r.looksFreeBySuffix ? '<span class="badge b-danger">yes</span>' : "no") + "</td>"
				+ "<td>" + esc(String(r.detectedAt).slice(0, 10)) + "</td></tr>"
			).join("");
		}}

		function applyTheme(theme) {{
			const next = theme === "light" ? "light" : "dark";
			document.documentElement.dataset.theme = next;
			const logo = document.getElementById("brand-logo");
			if (logo) logo.setAttribute("src", next === "light" ? "logo-light.svg" : "logo.svg");
			const btn = document.getElementById("theme-toggle");
			if (btn) {{
				btn.textContent = next === "light" ? "Dark" : "Light";
				btn.setAttribute("aria-pressed", String(next === "light"));
				btn.setAttribute("aria-label", next === "light" ? "Switch to dark theme" : "Switch to light theme");
			}}
		}}

		function savedTheme() {{
			try {{
				const v = localStorage.getItem("radar-theme");
				return v === "light" || v === "dark" ? v : null;
			}} catch (_) {{
				return null;
			}}
		}}

		applyTheme(document.documentElement.dataset.theme || "dark");
		document.getElementById("theme-toggle").addEventListener("click", () => {{
			const next = document.documentElement.dataset.theme === "light" ? "dark" : "light";
			try {{ localStorage.setItem("radar-theme", next); }} catch (_) {{}}
			applyTheme(next);
		}});
		if (window.matchMedia) {{
			const mq = window.matchMedia("(prefers-color-scheme: light)");
			const onSchemeChange = (e) => {{ if (!savedTheme()) applyTheme(e.matches ? "light" : "dark"); }};
			if (mq.addEventListener) mq.addEventListener("change", onSchemeChange);
		}}

		for (const id of ["f-search","f-provider","f-profile","f-privacy","f-max-lat","f-min-up","f-tools","f-vision","f-no-tool-only"]) {{
			document.getElementById(id).addEventListener("input", renderModels);
			document.getElementById(id).addEventListener("change", renderModels);
		}}
		renderModels();
		renderTimeline();
		renderRevoked();
	</script>
</body>
</html>
"##
    );
    Ok(html)
}

pub fn emit_status_page(public_dir: &Path, all_output: &AllProvidersOutput) -> Result<PathBuf> {
    let file_path = public_dir.join("index.html");
    let html = render_status_page(all_output)?;
    write_text_atomic(&file_path, &html)?;
    Ok(file_path)
}
