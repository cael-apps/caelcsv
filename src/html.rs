use crate::config::CaelCsvConfig;
use crate::APP_META;
use cael_core::themes::{load_custom_css, neutralize_style_close, resolve_theme_css, ThemeInfo};
use cael_core::util::strip_bidi_controls;
use cael_shell::appearance::effective_theme_str;
use cael_shell::csp::{build_csp, generate_nonce, safe_json_for_script_tag, CspOptions};
use cael_shell::webview::custom_protocol_origin;
use cael_ui::{
    render_html_root_attrs, render_shared_overlays_html, render_skip_link_html,
    render_sr_announcer_html,
};
use serde_json::Value;

pub struct HtmlShellParams<'a> {
    pub cfg: &'a CaelCsvConfig,
    pub system_dark: bool,
    pub version: &'a str,
    pub themes: &'a [ThemeInfo],
    pub is_registered: bool,
    pub initial_error: Option<&'a str>,
}

/// Builds the main application HTML document with a fresh 128-bit cryptographic CSP nonce,
/// escaped boot JSON inside `<head>`, neutralized theme/custom CSS, and shared `cael-ui` chrome.
pub fn build_index_html(params: &HtmlShellParams<'_>) -> String {
    let nonce = generate_nonce();
    let app_origin = custom_protocol_origin(APP_META.slug);
    let csp = build_csp(&CspOptions {
        nonce: &nonce,
        app_origin: &app_origin,
        extra_img_origins: &[],
        allow_remote_https_images: false,
        allow_data_images: true,
        allow_unsafe_inline_styles: true,
    });

    let eff_theme = effective_theme_str(params.cfg.theme_mode, params.system_dark);
    let root_attrs = render_html_root_attrs(
        eff_theme,
        params.cfg.theme_mode_str(),
        params.cfg.boost_contrast,
        params.cfg.backdrop_blur,
    );

    let theme_css = neutralize_style_close(&resolve_theme_css(&APP_META, &params.cfg.color_theme));
    let custom_css = neutralize_style_close(&load_custom_css(&APP_META));

    let safe_recent: Vec<serde_json::Value> = params
        .cfg
        .recent_files
        .iter()
        .map(|p| {
            serde_json::json!({
                "path": p,
                "displayPath": strip_bidi_controls(p),
            })
        })
        .collect();

    let boot_json = serde_json::json!({
        "appName": APP_META.display_name,
        "version": params.version,
        "description": APP_META.description,
        "repoUrl": APP_META.repo_url(),
        "licenseUrl": "https://opensource.org/license/mit",
        "iconUrl": "/icon-128.png",
        "themes": params.themes,
        "config": {
            "themeMode": params.cfg.theme_mode_str(),
            "colorTheme": params.cfg.color_theme,
            "boostContrast": params.cfg.boost_contrast,
            "backdropBlur": params.cfg.backdrop_blur,
            "micaBackdrop": params.cfg.mica_backdrop,
            "matchTitlebarColor": params.cfg.match_titlebar_color,
            "gpuAcceleration": params.cfg.gpu_acceleration,
            "alwaysOnTop": params.cfg.always_on_top,
            "showMemoryMetrics": params.cfg.show_memory_metrics,
            "hasHeaderDefault": params.cfg.has_header_default,
            "zoomPercent": params.cfg.zoom_percent,
        },
        "recentFiles": safe_recent,
        "isRegistered": params.is_registered,
        "isWindows": cfg!(target_os = "windows"),
        "initialError": params.initial_error.map(strip_bidi_controls),
    });

    build_index_html_with_css(
        &nonce,
        &csp,
        &root_attrs,
        &theme_css,
        &custom_css,
        &boot_json,
    )
}

/// Inner pure builder (testable with arbitrary hostile payloads without touching user config dirs).
pub fn build_index_html_with_css(
    nonce: &str,
    csp: &str,
    root_attrs: &str,
    theme_css: &str,
    custom_css: &str,
    boot_payload: &Value,
) -> String {
    let safe_theme_css = neutralize_style_close(theme_css);
    let safe_custom_css = neutralize_style_close(custom_css);
    let safe_boot = safe_json_for_script_tag(boot_payload);
    let skip_link = render_skip_link_html("#table-region", "Skip to table");
    let sr_announcer = render_sr_announcer_html();
    let overlays = render_shared_overlays_html();

    format!(
        r#"<!DOCTYPE html>
<html {root_attrs}>
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <meta http-equiv="Content-Security-Policy" content="{csp}">
  <title>CaelCSV</title>
  <link rel="stylesheet" href="/cael/base-tokens.css">
  <link rel="stylesheet" href="/cael/chrome.css">
  <link rel="stylesheet" href="/app.css">
  <style id="cael-theme-css">{safe_theme_css}</style>
  <style id="cael-custom-css">{safe_custom_css}</style>
  <script nonce="{nonce}">window.__BOOT__={safe_boot};</script>
</head>
<body>
  <div id="app-root">
    {skip_link}
    {sr_announcer}
    <header id="toolbar" role="toolbar" aria-label="CaelCSV toolbar"></header>

    <div id="diagnostic-banner" class="csv-banner hidden" role="alert" aria-live="assertive">
      <span id="diagnostic-banner-text" class="csv-banner-text"></span>
      <button class="tb-btn" id="diagnostic-banner-close" type="button" title="Dismiss notice" aria-label="Dismiss notice">✕</button>
    </div>

    <div id="find-bar" class="csv-filter-bar hidden" role="search" aria-label="Filter table">
      <div class="find-row">
        <label class="sr-only" for="filter-col">Filter column</label>
        <select id="filter-col" class="tb-select" aria-label="Filter column">
          <option value="all">All columns</option>
        </select>
        <label class="sr-only" for="find-input">Filter query</label>
        <input id="find-input" type="search" placeholder="Filter or find rows…" autocomplete="off" spellcheck="false">
        <label class="pop-check filter-case-label" title="Case sensitive">
          <input id="filter-case" type="checkbox">
          <span>Aa</span>
        </label>
        <span id="find-count" aria-live="polite">0 / 0</span>
        <button id="btn-find-prev" class="tb-btn" type="button" title="Previous match (Shift+Enter)">Prev</button>
        <button id="btn-find-next" class="tb-btn" type="button" title="Next match (Enter)">Next</button>
        <button id="btn-replace-toggle" class="tb-btn" type="button" title="Toggle Find &amp; Replace (Ctrl+H)" aria-expanded="false" aria-controls="replace-row">Replace</button>
        <button id="btn-filter-clear" class="tb-btn" type="button" title="Clear filter">Clear</button>
        <button id="btn-filter-close" class="tb-btn" type="button" title="Close filter bar (Esc)" aria-label="Close filter bar">✕</button>
      </div>
      <div id="replace-row" class="replace-row hidden">
        <label class="sr-only" for="replace-input">Replace text</label>
        <input id="replace-input" type="text" placeholder="Replace with…" autocomplete="off" spellcheck="false">
        <label class="pop-check filter-case-label" title="Match entire cell">
          <input id="replace-whole-cell" type="checkbox">
          <span>Whole cell</span>
        </label>
        <button id="btn-replace-one" class="tb-btn" type="button" title="Replace focused match" disabled>Replace</button>
        <button id="btn-replace-all" class="tb-btn" type="button" title="Replace all matches in view" disabled>Replace All</button>
      </div>
    </div>

    <div id="progress-wrap" class="progress-wrap hidden">
      <progress id="busy-progress" aria-label="Processing table"></progress>
      <span id="progress-label">Loading…</span>
    </div>

    <div id="conflict-banner" class="conflict-banner hidden" role="alert" aria-live="assertive"></div>

    <main id="workspace">
      <section id="empty-state" class="empty-state" aria-label="Welcome">
        <div class="empty-card">
          <img class="empty-icon" src="/icon-128.png" alt="">
          <h1>CaelCSV</h1>
          <p class="empty-subtitle">Fast offline CSV &amp; TSV viewer, profiler, and spreadsheet-lite editor with formula-safe copy &amp; export.</p>
          <div class="empty-actions">
            <button id="btn-empty-open" class="about-btn about-btn-primary" type="button">Open CSV / TSV File…</button>
            <button id="btn-empty-new" class="about-btn" type="button">New Empty CSV</button>
          </div>
          <div id="recent-files-wrap" class="recent-files-wrap hidden">
            <h2>Recent Files</h2>
            <ul id="recent-files-list" class="recent-files-list"></ul>
          </div>
          <p class="empty-hint">Shortcuts: <kbd>Ctrl+N</kbd> New · <kbd>Ctrl+O</kbd> Open · <kbd>Ctrl+S</kbd> Save · <kbd>Ctrl+F</kbd> Filter · <kbd>Ctrl+H</kbd> Replace · <kbd>Ctrl+K</kbd> Commands</p>
        </div>
      </section>

      <div id="table-shell" class="table-shell hidden">
        <div id="table-region" class="table-region" tabindex="-1" aria-label="Table viewer">
          <div id="table-viewport" class="table-viewport">
            <table id="data-table" class="csv-table" role="grid">
              <caption id="table-caption" class="sr-only">CSV Table</caption>
              <colgroup id="table-colgroup"></colgroup>
              <thead id="table-head"></thead>
              <tbody id="table-body"></tbody>
            </table>
          </div>
        </div>

        <aside id="profile-panel" class="profile-panel hidden" aria-label="Column profile">
          <div class="profile-header">
            <h2>Column Profile</h2>
            <button id="btn-profile-close" class="tb-btn" type="button" title="Close profile panel" aria-label="Close column profile">✕</button>
          </div>
          <div id="profile-body" class="profile-body"></div>
        </aside>
      </div>
    </main>

    <section id="cell-inspector" class="cell-inspector hidden" aria-label="Selected cell inspector">
      <div class="inspector-meta">
        <div class="inspector-meta-left">
          <span id="inspector-coord" class="inspector-coord">No cell selected</span>
          <span id="inspector-formula-badge" class="formula-badge hidden" role="status"></span>
        </div>
        <div class="inspector-actions">
          <button id="btn-copy-cell-safe" class="about-btn" type="button" title="Copy cell value neutralized against spreadsheet formula injection" disabled>Copy Cell (Safe)</button>
          <button id="btn-copy-cell-raw" class="about-btn" type="button" title="Copy literal unneutralized cell value" disabled>Copy Cell (Raw)</button>
          <button id="btn-copy-row-safe" class="about-btn" type="button" title="Copy selected row as formula-safe RFC-4180 CSV" disabled>Copy Row (CSV Safe)</button>
        </div>
      </div>
      <textarea id="inspector-value" class="inspector-value" readonly spellcheck="false" aria-label="Selected cell full text" placeholder="Select a cell to inspect its full text…"></textarea>
    </section>

    <footer id="status-bar" class="hidden" aria-label="Status bar"></footer>

    {overlays}
  </div>
  <script nonce="{nonce}" src="/cael/chrome.js"></script>
  <script nonce="{nonce}" src="/app.js"></script>
</body>
</html>"#
    )
}
