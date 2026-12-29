use crate::config::CaelCsvConfig;
use crate::APP_META;
use cael_core::fonts::UserFontsPayload;
use cael_core::i18n::{strip_unsafe_bidi_controls, I18nBootPayload, Localizer};
use cael_core::themes::{
    load_custom_css, neutralize_style_close, render_accent_override_css, resolve_theme_css,
    sanitize_accent_pref, ThemeInfo, ThemeWarning, ACCENT_VALUE_DEFAULT,
};
use cael_core::util::{escape_html_text, strip_bidi_controls};
use cael_shell::appearance::effective_theme_str;
use cael_shell::csp::{build_csp, generate_nonce, safe_json_for_script_tag, CspOptions};
use cael_shell::webview::custom_protocol_origin;
use cael_ui::{
    render_html_root_attrs_with_locale, render_shared_overlays_html_i18n, render_skip_link_html,
    render_sr_announcer_html,
};
use serde_json::Value;

pub struct HtmlShellParams<'a> {
    pub cfg: &'a CaelCsvConfig,
    pub system_dark: bool,
    pub version: &'a str,
    pub themes: &'a [ThemeInfo],
    pub theme_warnings: &'a [ThemeWarning],
    pub is_registered: bool,
    pub initial_error: Option<&'a str>,
    pub localizer: &'a Localizer,
    pub i18n: &'a I18nBootPayload,
    pub user_fonts: &'a UserFontsPayload,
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
    let root_attrs = render_html_root_attrs_with_locale(
        params.localizer.active_locale(),
        params.localizer.dir().as_str(),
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
        "description": params.localizer.t("caelcsv.app.description"),
        "repoUrl": APP_META.repo_url(),
        "licenseUrl": "https://opensource.org/license/mit",
        "iconUrl": "/icon-128.png",
        "themes": params.themes,
        "themeWarnings": params.theme_warnings,
        "config": {
            "themeMode": params.cfg.theme_mode_str(),
            "colorTheme": params.cfg.color_theme,
            "accentLight": sanitize_accent_pref(&params.cfg.accent_light),
            "accentDark": sanitize_accent_pref(&params.cfg.accent_dark),
            "uiFont": params.cfg.ui_font,
            "monoFont": params.cfg.mono_font,
            "boostContrast": params.cfg.boost_contrast,
            "backdropBlur": params.cfg.backdrop_blur,
            "micaBackdrop": params.cfg.mica_backdrop,
            "matchTitlebarColor": params.cfg.match_titlebar_color,
            "gpuAcceleration": params.cfg.gpu_acceleration,
            "alwaysOnTop": params.cfg.always_on_top,
            "showMemoryMetrics": params.cfg.show_memory_metrics,
            "hasHeaderDefault": params.cfg.has_header_default,
            "zoomPercent": params.cfg.zoom_percent,
            "language": params.cfg.language,
        },
        "recentFiles": safe_recent,
        "isRegistered": params.is_registered,
        "isWindows": cfg!(target_os = "windows"),
        "initialError": params.initial_error.map(strip_bidi_controls),
        "i18n": params.i18n,
        "userFonts": params.user_fonts,
    });

    build_index_html_with_css(
        &nonce,
        &csp,
        &root_attrs,
        &theme_css,
        &custom_css,
        &boot_json,
        params.localizer,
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
    localizer: &Localizer,
) -> String {
    let safe_theme_css = neutralize_style_close(theme_css);
    let accent_light = boot_payload
        .get("config")
        .and_then(|c| c.get("accentLight"))
        .and_then(Value::as_str)
        .unwrap_or(ACCENT_VALUE_DEFAULT);
    let accent_dark = boot_payload
        .get("config")
        .and_then(|c| c.get("accentDark"))
        .and_then(Value::as_str)
        .unwrap_or(ACCENT_VALUE_DEFAULT);
    let accent_css = render_accent_override_css(accent_light, accent_dark);
    let safe_custom_css = neutralize_style_close(custom_css);
    let mut style_css = safe_theme_css;
    if !accent_css.is_empty() {
        style_css.push_str("\n/* accent overrides */\n");
        style_css.push_str(&accent_css);
    }
    if !safe_custom_css.trim().is_empty() {
        style_css.push_str("\n/* custom.css */\n");
        style_css.push_str(&safe_custom_css);
    }
    let safe_boot = safe_json_for_script_tag(boot_payload);

    let skip_label = strip_unsafe_bidi_controls(localizer.t("caelcsv.a11y.skip_to_table"));
    let skip_link = render_skip_link_html("#table-region", &skip_label);
    let sr_announcer = render_sr_announcer_html();
    let ctx_menu_label = strip_unsafe_bidi_controls(localizer.t("common.a11y.context_menu"));
    let palette_label = strip_unsafe_bidi_controls(localizer.t("common.a11y.command_palette"));
    let overlays = render_shared_overlays_html_i18n(&ctx_menu_label, &palette_label);

    let t = |key: &str| escape_html_text(&strip_unsafe_bidi_controls(localizer.t(key)));

    let toolbar_aria = t("caelcsv.a11y.toolbar");
    let dismiss_notice = t("caelcsv.a11y.dismiss_notice");
    let filter_table_aria = t("caelcsv.a11y.filter_table");
    let filter_col_label = t("caelcsv.a11y.filter_column");
    let all_columns = t("caelcsv.filter.all_columns");
    let filter_query_label = t("caelcsv.a11y.filter_query");
    let filter_placeholder = t("caelcsv.filter.placeholder");
    let case_sensitive_title = t("caelcsv.filter.case_sensitive_title");
    let filter_prev = t("caelcsv.filter.prev");
    let filter_prev_title = t("caelcsv.filter.prev_title");
    let filter_next = t("caelcsv.filter.next");
    let filter_next_title = t("caelcsv.filter.next_title");
    let filter_replace = t("caelcsv.filter.replace");
    let replace_toggle_title = t("caelcsv.filter.replace_toggle_title");
    let filter_clear = t("caelcsv.filter.clear");
    let filter_clear_title = t("caelcsv.filter.clear_title");
    let filter_close_title = t("caelcsv.filter.close_title");
    let close_filter_bar_aria = t("caelcsv.a11y.close_filter_bar");
    let replace_text_label = t("caelcsv.a11y.replace_text");
    let replace_placeholder = t("caelcsv.filter.replace_placeholder");
    let whole_cell_title = t("caelcsv.filter.whole_cell_title");
    let whole_cell = t("caelcsv.filter.whole_cell");
    let replace_one_title = t("caelcsv.filter.replace_one_title");
    let replace_all = t("caelcsv.filter.replace_all");
    let replace_all_title = t("caelcsv.filter.replace_all_title");
    let processing_table_aria = t("caelcsv.a11y.processing_table");
    let progress_loading = t("caelcsv.progress.loading");
    let welcome_aria = t("caelcsv.a11y.welcome");
    let empty_subtitle = t("caelcsv.empty.subtitle");
    let empty_open_file = t("caelcsv.empty.open_file");
    let empty_new_csv = t("caelcsv.empty.new_csv");
    let empty_recent_files = t("caelcsv.empty.recent_files");
    let empty_shortcuts_label = t("caelcsv.empty.shortcuts_label");
    let empty_shortcut_new = t("caelcsv.empty.shortcut_new");
    let empty_shortcut_open = t("caelcsv.empty.shortcut_open");
    let empty_shortcut_save = t("caelcsv.empty.shortcut_save");
    let empty_shortcut_filter = t("caelcsv.empty.shortcut_filter");
    let empty_shortcut_replace = t("caelcsv.empty.shortcut_replace");
    let empty_shortcut_commands = t("caelcsv.empty.shortcut_commands");
    let table_viewer_aria = t("caelcsv.a11y.table_viewer");
    let table_caption_default = t("caelcsv.a11y.table_caption_default");
    let column_profile_aria = t("caelcsv.a11y.column_profile");
    let profile_title = t("caelcsv.profile.title");
    let profile_close_title = t("caelcsv.profile.close_title");
    let close_column_profile_aria = t("caelcsv.a11y.close_column_profile");
    let inspector_aria = t("caelcsv.a11y.selected_cell_inspector");
    let inspector_no_cell = t("caelcsv.inspector.no_cell");
    let copy_cell_safe = t("caelcsv.inspector.copy_cell_safe");
    let copy_cell_safe_title = t("caelcsv.inspector.copy_cell_safe_title");
    let copy_cell_raw = t("caelcsv.inspector.copy_cell_raw");
    let copy_cell_raw_title = t("caelcsv.inspector.copy_cell_raw_title");
    let copy_row_safe = t("caelcsv.inspector.copy_row_safe");
    let copy_row_safe_title = t("caelcsv.inspector.copy_row_safe_title");
    let inspector_full_text_aria = t("caelcsv.a11y.selected_cell_full_text");
    let inspector_placeholder = t("caelcsv.inspector.placeholder");
    let status_bar_aria = t("caelcsv.a11y.status_bar");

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
  <style id="cael-theme-style">{style_css}</style>
  <script nonce="{nonce}">window.__BOOT__={safe_boot};</script>
</head>
<body>
  <div id="app-root">
    {skip_link}
    {sr_announcer}
    <header id="toolbar" role="toolbar" aria-label="{toolbar_aria}" data-i18n-aria-label="caelcsv.a11y.toolbar"></header>

    <div id="diagnostic-banner" class="csv-banner hidden" role="alert" aria-live="assertive">
      <span id="diagnostic-banner-text" class="csv-banner-text"></span>
      <button class="tb-btn" id="diagnostic-banner-close" type="button" title="{dismiss_notice}" data-i18n-title="caelcsv.a11y.dismiss_notice" aria-label="{dismiss_notice}" data-i18n-aria-label="caelcsv.a11y.dismiss_notice">✕</button>
    </div>

    <div id="find-bar" class="csv-filter-bar hidden" role="search" aria-label="{filter_table_aria}" data-i18n-aria-label="caelcsv.a11y.filter_table">
      <div class="find-row">
        <label class="sr-only" for="filter-col" data-i18n="caelcsv.a11y.filter_column">{filter_col_label}</label>
        <select id="filter-col" class="tb-select" aria-label="{filter_col_label}" data-i18n-aria-label="caelcsv.a11y.filter_column">
          <option value="all" data-i18n="caelcsv.filter.all_columns">{all_columns}</option>
        </select>
        <label class="sr-only" for="find-input" data-i18n="caelcsv.a11y.filter_query">{filter_query_label}</label>
        <input id="find-input" type="search" placeholder="{filter_placeholder}" data-i18n-placeholder="caelcsv.filter.placeholder" autocomplete="off" spellcheck="false">
        <label class="pop-check filter-case-label" title="{case_sensitive_title}" data-i18n-title="caelcsv.filter.case_sensitive_title">
          <input id="filter-case" type="checkbox">
          <span>Aa</span>
        </label>
        <span id="find-count" aria-live="polite">0 / 0</span>
        <button id="btn-find-prev" class="tb-btn" type="button" title="{filter_prev_title}" data-i18n-title="caelcsv.filter.prev_title" data-i18n="caelcsv.filter.prev">{filter_prev}</button>
        <button id="btn-find-next" class="tb-btn" type="button" title="{filter_next_title}" data-i18n-title="caelcsv.filter.next_title" data-i18n="caelcsv.filter.next">{filter_next}</button>
        <button id="btn-replace-toggle" class="tb-btn" type="button" title="{replace_toggle_title}" data-i18n-title="caelcsv.filter.replace_toggle_title" aria-expanded="false" aria-controls="replace-row" data-i18n="caelcsv.filter.replace">{filter_replace}</button>
        <button id="btn-filter-clear" class="tb-btn" type="button" title="{filter_clear_title}" data-i18n-title="caelcsv.filter.clear_title" data-i18n="caelcsv.filter.clear">{filter_clear}</button>
        <button id="btn-filter-close" class="tb-btn" type="button" title="{filter_close_title}" data-i18n-title="caelcsv.filter.close_title" aria-label="{close_filter_bar_aria}" data-i18n-aria-label="caelcsv.a11y.close_filter_bar">✕</button>
      </div>
      <div id="replace-row" class="replace-row hidden">
        <label class="sr-only" for="replace-input" data-i18n="caelcsv.a11y.replace_text">{replace_text_label}</label>
        <input id="replace-input" type="text" placeholder="{replace_placeholder}" data-i18n-placeholder="caelcsv.filter.replace_placeholder" autocomplete="off" spellcheck="false">
        <label class="pop-check filter-case-label" title="{whole_cell_title}" data-i18n-title="caelcsv.filter.whole_cell_title">
          <input id="replace-whole-cell" type="checkbox">
          <span data-i18n="caelcsv.filter.whole_cell">{whole_cell}</span>
        </label>
        <button id="btn-replace-one" class="tb-btn" type="button" title="{replace_one_title}" data-i18n-title="caelcsv.filter.replace_one_title" disabled data-i18n="caelcsv.filter.replace">{filter_replace}</button>
        <button id="btn-replace-all" class="tb-btn" type="button" title="{replace_all_title}" data-i18n-title="caelcsv.filter.replace_all_title" disabled data-i18n="caelcsv.filter.replace_all">{replace_all}</button>
      </div>
    </div>

    <div id="progress-wrap" class="progress-wrap hidden">
      <progress id="busy-progress" aria-label="{processing_table_aria}" data-i18n-aria-label="caelcsv.a11y.processing_table"></progress>
      <span id="progress-label">{progress_loading}</span>
    </div>

    <div id="conflict-banner" class="conflict-banner hidden" role="alert" aria-live="assertive"></div>

    <main id="workspace">
      <section id="empty-state" class="empty-state" aria-label="{welcome_aria}" data-i18n-aria-label="caelcsv.a11y.welcome">
        <div class="empty-card">
          <img class="empty-icon" src="/icon-128.png" alt="">
          <h1>CaelCSV</h1>
          <p class="empty-subtitle" data-i18n="caelcsv.empty.subtitle">{empty_subtitle}</p>
          <div class="empty-actions">
            <button id="btn-empty-open" class="about-btn about-btn-primary" type="button" data-i18n="caelcsv.empty.open_file">{empty_open_file}</button>
            <button id="btn-empty-new" class="about-btn" type="button" data-i18n="caelcsv.empty.new_csv">{empty_new_csv}</button>
          </div>
          <div id="recent-files-wrap" class="recent-files-wrap hidden">
            <h2 data-i18n="caelcsv.empty.recent_files">{empty_recent_files}</h2>
            <ul id="recent-files-list" class="recent-files-list"></ul>
          </div>
          <p class="empty-hint"><span data-i18n="caelcsv.empty.shortcuts_label">{empty_shortcuts_label}</span> <kbd>Ctrl+N</kbd> <span data-i18n="caelcsv.empty.shortcut_new">{empty_shortcut_new}</span> · <kbd>Ctrl+O</kbd> <span data-i18n="caelcsv.empty.shortcut_open">{empty_shortcut_open}</span> · <kbd>Ctrl+S</kbd> <span data-i18n="caelcsv.empty.shortcut_save">{empty_shortcut_save}</span> · <kbd>Ctrl+F</kbd> <span data-i18n="caelcsv.empty.shortcut_filter">{empty_shortcut_filter}</span> · <kbd>Ctrl+H</kbd> <span data-i18n="caelcsv.empty.shortcut_replace">{empty_shortcut_replace}</span> · <kbd>Ctrl+K</kbd> <span data-i18n="caelcsv.empty.shortcut_commands">{empty_shortcut_commands}</span></p>
        </div>
      </section>

      <div id="table-shell" class="table-shell hidden">
        <div id="table-region" class="table-region" dir="ltr" tabindex="-1" aria-label="{table_viewer_aria}" data-i18n-aria-label="caelcsv.a11y.table_viewer">
          <div id="table-viewport" class="table-viewport">
            <table id="data-table" class="csv-table" dir="ltr" role="grid">
              <caption id="table-caption" class="sr-only">{table_caption_default}</caption>
              <colgroup id="table-colgroup"></colgroup>
              <thead id="table-head"></thead>
              <tbody id="table-body"></tbody>
            </table>
          </div>
        </div>

        <aside id="profile-panel" class="profile-panel hidden" aria-label="{column_profile_aria}" data-i18n-aria-label="caelcsv.a11y.column_profile">
          <div class="profile-header">
            <h2 data-i18n="caelcsv.profile.title">{profile_title}</h2>
            <button id="btn-profile-close" class="tb-btn" type="button" title="{profile_close_title}" data-i18n-title="caelcsv.profile.close_title" aria-label="{close_column_profile_aria}" data-i18n-aria-label="caelcsv.a11y.close_column_profile">✕</button>
          </div>
          <div id="profile-body" class="profile-body"></div>
        </aside>
      </div>
    </main>

    <section id="cell-inspector" class="cell-inspector hidden" aria-label="{inspector_aria}" data-i18n-aria-label="caelcsv.a11y.selected_cell_inspector">
      <div class="inspector-meta">
        <div class="inspector-meta-left">
          <span id="inspector-coord" class="inspector-coord">{inspector_no_cell}</span>
          <span id="inspector-formula-badge" class="formula-badge hidden" role="status"></span>
        </div>
        <div class="inspector-actions">
          <button id="btn-copy-cell-safe" class="about-btn" type="button" title="{copy_cell_safe_title}" data-i18n-title="caelcsv.inspector.copy_cell_safe_title" disabled data-i18n="caelcsv.inspector.copy_cell_safe">{copy_cell_safe}</button>
          <button id="btn-copy-cell-raw" class="about-btn" type="button" title="{copy_cell_raw_title}" data-i18n-title="caelcsv.inspector.copy_cell_raw_title" disabled data-i18n="caelcsv.inspector.copy_cell_raw">{copy_cell_raw}</button>
          <button id="btn-copy-row-safe" class="about-btn" type="button" title="{copy_row_safe_title}" data-i18n-title="caelcsv.inspector.copy_row_safe_title" disabled data-i18n="caelcsv.inspector.copy_row_safe">{copy_row_safe}</button>
        </div>
      </div>
      <textarea id="inspector-value" class="inspector-value" dir="ltr" readonly spellcheck="false" aria-label="{inspector_full_text_aria}" data-i18n-aria-label="caelcsv.a11y.selected_cell_full_text" placeholder="{inspector_placeholder}" data-i18n-placeholder="caelcsv.inspector.placeholder"></textarea>
    </section>

    <footer id="status-bar" class="hidden" aria-label="{status_bar_aria}" data-i18n-aria-label="caelcsv.a11y.status_bar"></footer>

    {overlays}
  </div>
  <script nonce="{nonce}" src="/cael/i18n.js"></script>
  <script nonce="{nonce}" src="/cael/chrome.js"></script>
  <script nonce="{nonce}" src="/app.js"></script>
</body>
</html>"#
    )
}
