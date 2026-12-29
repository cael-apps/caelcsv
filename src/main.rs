#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use cael_core::app_meta::AppMeta;
use cael_core::fonts::{list_system_fonts, sanitize_font_pref, SystemFonts, UserFontStore};
use cael_core::i18n::{sanitize_config_language, write_exported_locale_atomic, Localizer};
use cael_core::metrics::sample_memory_metrics;
use cael_core::single_instance;
use cael_core::storage::{compute_fingerprint, fingerprint_file, ContentFingerprint};
use cael_core::themes;
use cael_core::updater;
use cael_core::util::{
    canonical_local_regular_file, has_ntfs_ads_colon, has_relative_symlink_component,
    is_symlink_or_reparse_path, is_unc_or_device_path_str, strip_bidi_controls,
    symlink_targets_unc,
};
use cael_core::watcher::{is_self_save, FileWatcher};
use cael_core::windows_assoc;
#[cfg(target_os = "windows")]
use cael_shell::appearance::effective_dark;
use cael_shell::appearance::{apply_window_appearance, effective_theme_str, ThemeMode};
use cael_shell::config_store::{load_from, DebouncedConfigWriter};
use cael_shell::csp::safe_json_for_script_tag;
use cael_shell::dialog::{AppDialogSpec, PendingDialogGuard};
use cael_shell::protocol::{build_asset_response, resolve_cael_asset};
#[cfg(target_os = "windows")]
use cael_shell::webview::build_webview2_browser_args;
use cael_shell::webview::{
    cleanup_stale_ephemeral_profiles, custom_protocol_origin, init_linux_webkit_env_pre_threads,
    prepare_web_context, WebViewLaunchOptions,
};
use cael_shell::window::{
    build_zero_flash_window, toggle_always_on_top, window_hwnd, WindowGeometry,
    ZeroFlashWindowOptions,
};
use caelcsv::config::CaelCsvConfig;
use caelcsv::editor::{
    cell_matches_find, parse_clipboard_grid, replace_in_cell, save_bytes_to_target, ColumnShift,
    EditableTable, UndoRedoKind, MAX_BATCH_CELLS,
};
use caelcsv::engine::{
    parse_delimiter_choice, CsvDocument, CsvError, DocumentSummary, QueryParams,
    MAX_EDITABLE_BYTES, MAX_FILE_BYTES, MAX_ROW_SLICE,
};
use caelcsv::export::{
    export_filtered_csv_default, export_rows_as_safe_csv, format_delimited_row, format_safe_cell,
    format_safe_csv_row, format_safe_tsv_row, is_formula_injection_risk,
    is_non_numeric_formula_risk,
};
use caelcsv::html::{build_index_html, HtmlShellParams};
use caelcsv::i18n::{build_export_locale_json, load_runtime_i18n};
use caelcsv::ipc::{
    is_same_app_origin, normalize_asset_path, parse_ipc_message, IncomingMessage,
    MAX_IPC_MESSAGE_BYTES,
};
use caelcsv::{APP_META, APP_VERSION};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Fullscreen, Window};
use wry::http::{header::CONTENT_TYPE, Response, StatusCode};
use wry::{WebView, WebViewBuilder};

#[cfg(target_os = "windows")]
use wry::WebViewBuilderExtWindows;

const APP_CSS: &str = include_str!("../assets/app.css");
const APP_JS: &str = include_str!("../assets/app.js");
const ICON_64_RGBA: &[u8] = include_bytes!("../assets/icon_64.rgba");
const ICON_128_PNG: &[u8] = include_bytes!("../assets/icon-128.png");

#[derive(Clone)]
enum DocumentBacking {
    Indexed(Arc<CsvDocument>),
    Editable(Arc<RwLock<EditableTable>>),
}

impl DocumentBacking {
    fn data_row_count(&self) -> usize {
        match self {
            DocumentBacking::Indexed(doc) => doc.data_row_count(),
            DocumentBacking::Editable(t) => {
                t.read().unwrap_or_else(|e| e.into_inner()).data_row_count()
            }
        }
    }

    fn row_slice(&self, start: usize, count: usize) -> Vec<Vec<String>> {
        match self {
            DocumentBacking::Indexed(doc) => doc.row_slice(start, count).unwrap_or_default(),
            DocumentBacking::Editable(t) => t
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .row_slice(start, count),
        }
    }

    fn read_data_rows_by_indices(&self, indices: &[u32]) -> Vec<Vec<String>> {
        match self {
            DocumentBacking::Indexed(doc) => {
                doc.read_data_rows_by_indices(indices).unwrap_or_default()
            }
            DocumentBacking::Editable(t) => t
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .read_data_rows_by_indices(indices),
        }
    }

    fn get_data_row(&self, data_row: usize) -> Option<Vec<String>> {
        match self {
            DocumentBacking::Indexed(doc) => doc.get_data_row(data_row).ok().flatten(),
            DocumentBacking::Editable(t) => t
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .get_data_row(data_row),
        }
    }

    fn query(
        &self,
        params: &QueryParams,
        cancel: &AtomicU64,
        query_id: u64,
    ) -> Result<Option<Vec<u32>>, CsvError> {
        match self {
            DocumentBacking::Indexed(doc) => doc.query(params, cancel, query_id),
            DocumentBacking::Editable(t) => t
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .query(params, cancel, query_id),
        }
    }

    fn profile_columns(
        &self,
        cancel: &AtomicU64,
        profile_id: u64,
    ) -> Result<caelcsv::engine::TableProfile, CsvError> {
        match self {
            DocumentBacking::Indexed(doc) => doc.profile_columns(cancel, profile_id),
            DocumentBacking::Editable(t) => t
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .profile_columns(cancel, profile_id),
        }
    }

    fn is_dirty(&self) -> bool {
        match self {
            DocumentBacking::Indexed(_) => false,
            DocumentBacking::Editable(t) => t.read().unwrap_or_else(|e| e.into_inner()).is_dirty(),
        }
    }

    fn is_untitled(&self) -> bool {
        match self {
            DocumentBacking::Indexed(_) => false,
            DocumentBacking::Editable(t) => {
                t.read().unwrap_or_else(|e| e.into_inner()).is_untitled()
            }
        }
    }

    fn is_editable(&self) -> bool {
        match self {
            DocumentBacking::Indexed(doc) => doc.read_only_reason().is_none(),
            DocumentBacking::Editable(_) => true,
        }
    }

    fn delimiter(&self) -> u8 {
        match self {
            DocumentBacking::Indexed(doc) => doc.delimiter,
            DocumentBacking::Editable(t) => t.read().unwrap_or_else(|e| e.into_inner()).delimiter,
        }
    }
}

#[derive(Debug, Clone)]
enum DeferredAction {
    NewUntitled,
    OpenDialog,
    OpenPath(PathBuf),
    ExternalOpen(PathBuf),
    Reload,
    SetDelimiter(Option<u8>),
    SetHasHeader(bool),
    CloseWindow,
}

#[derive(Debug, Clone)]
enum PendingAction {
    OpenExternalUrl(String),
    UnsavedThen(DeferredAction),
}

#[derive(Debug, Clone)]
struct PendingFocus {
    data_idx: usize,
    col: Option<usize>,
    move_dir: Option<String>,
}

enum DiskCheckOutcome {
    Missing,
    Fingerprint(ContentFingerprint),
    LargeFileChanged,
    Error,
}

enum UserEvent {
    Ipc(String),
    ExternalOpen(Option<PathBuf>),
    LoadFinished {
        doc_version: u64,
        result: Result<Arc<CsvDocument>, CsvError>,
    },
    QueryFinished {
        doc_version: u64,
        query_id: u64,
        result: Result<Option<Vec<u32>>, CsvError>,
    },
    ProfileFinished {
        doc_version: u64,
        profile_id: u64,
        result: Result<caelcsv::engine::TableProfile, CsvError>,
    },
    UpdateFinished(updater::UpdateCheckResult),
    FontsListed(SystemFonts),
    ExportFinished {
        doc_version: u64,
        result: Result<PathBuf, String>,
    },
    FileChangedOnDisk(PathBuf),
    DiskCheckFinished {
        doc_version: u64,
        path: PathBuf,
        outcome: DiskCheckOutcome,
    },
    CloseRequested,
    ForceClose,
}

struct CliArgs {
    new_window: bool,
    file_path: Option<PathBuf>,
}

enum CliOutcome {
    Exit(i32),
    Run(CliArgs),
}

fn print_help(localizer: &Localizer) {
    let description = localizer.t("caelcsv.app.description");
    println!(
        "{}",
        localizer.t_fmt(
            "caelcsv.cli.help",
            &[
                ("app", APP_META.display_name),
                ("version", APP_VERSION),
                ("description", description),
                ("slug", APP_META.slug),
            ],
        )
    );
}

fn ensure_safe_dir_with_base(base: Option<&Path>, dir: &Path) -> Result<(), String> {
    let raw = dir.to_string_lossy();
    if is_unc_or_device_path_str(&raw) || has_ntfs_ads_colon(dir) || symlink_targets_unc(dir) {
        return Err("Invalid directory path".to_string());
    }
    if let Some(b) = base {
        if has_relative_symlink_component(b, dir) {
            return Err("Invalid directory path".to_string());
        }
    }
    match std::fs::symlink_metadata(dir) {
        Ok(meta) => {
            if is_symlink_or_reparse_path(dir, &meta) || !meta.file_type().is_dir() {
                return Err("Invalid directory path".to_string());
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
            if symlink_targets_unc(dir) {
                return Err("Invalid directory path".to_string());
            }
            if let Some(b) = base {
                if has_relative_symlink_component(b, dir) {
                    return Err("Invalid directory path".to_string());
                }
            }
            let meta = std::fs::symlink_metadata(dir).map_err(|err| err.to_string())?;
            if is_symlink_or_reparse_path(dir, &meta) || !meta.file_type().is_dir() {
                return Err("Invalid directory path".to_string());
            }
            Ok(())
        }
        Err(e) => Err(e.to_string()),
    }
}

fn ensure_safe_dir(dir: &Path) -> Result<(), String> {
    // `APP_META.locales_dir()` is `<config_dir>/<publisher>/<app>/locales`; walk up three levels
    // so every existing app-owned component (`Cael`/`cael`, `CaelCSV`/`caelcsv`, `locales`)
    // is checked without rejecting legitimate OS-level symlinks above `config_dir`.
    let base = dir.parent().and_then(Path::parent).and_then(Path::parent);
    ensure_safe_dir_with_base(base, dir)
}

fn parse_cli() -> CliOutcome {
    let mut new_window = false;
    let mut file_path: Option<PathBuf> = None;
    let mut positional_only = false;

    for arg in std::env::args_os().skip(1) {
        if !positional_only {
            if let Some(s) = arg.to_str() {
                match s {
                    "-h" | "--help" => {
                        let (loc, _) = load_runtime_i18n("system");
                        print_help(&loc);
                        return CliOutcome::Exit(0);
                    }
                    "-V" | "--version" => {
                        println!("{} {}", APP_META.display_name, APP_VERSION);
                        return CliOutcome::Exit(0);
                    }
                    "--new-window" => {
                        new_window = true;
                        continue;
                    }
                    "--register" => {
                        let (loc, _) = load_runtime_i18n("system");
                        return match windows_assoc::register(&APP_META) {
                            Ok(()) => {
                                println!("{}", loc.t("caelcsv.cli.registered"));
                                CliOutcome::Exit(0)
                            }
                            Err(e) => {
                                eprintln!(
                                    "{}",
                                    loc.t_fmt(
                                        "caelcsv.cli.register_failed",
                                        &[("error", e.as_str())],
                                    )
                                );
                                CliOutcome::Exit(1)
                            }
                        };
                    }
                    "--unregister" => {
                        let (loc, _) = load_runtime_i18n("system");
                        return match windows_assoc::unregister(&APP_META) {
                            Ok(()) => {
                                println!("{}", loc.t("caelcsv.cli.unregistered"));
                                CliOutcome::Exit(0)
                            }
                            Err(e) => {
                                eprintln!(
                                    "{}",
                                    loc.t_fmt(
                                        "caelcsv.cli.unregister_failed",
                                        &[("error", e.as_str())],
                                    )
                                );
                                CliOutcome::Exit(1)
                            }
                        };
                    }
                    "--" => {
                        positional_only = true;
                        continue;
                    }
                    _ => {}
                }
            }
        }
        if file_path.is_none() {
            file_path = Some(PathBuf::from(arg));
        }
    }

    CliOutcome::Run(CliArgs {
        new_window,
        file_path,
    })
}

fn sanitize_display_filename(name: &str) -> String {
    strip_bidi_controls(name)
        .chars()
        .filter(|c| !c.is_control() && !matches!(*c, '\u{2028}' | '\u{2029}'))
        .collect()
}

fn shift_col_index(col: Option<usize>, shift: ColumnShift) -> Option<usize> {
    let c = col?;
    match shift {
        ColumnShift::Inserted(idx) => {
            if c >= idx {
                Some(c + 1)
            } else {
                Some(c)
            }
        }
        ColumnShift::Deleted(idx) => {
            if c == idx {
                None
            } else if c > idx {
                Some(c - 1)
            } else {
                Some(c)
            }
        }
    }
}

fn delimiter_override_str(delim: Option<u8>) -> &'static str {
    match delim {
        None => "auto",
        Some(b',') => ",",
        Some(b'\t') => "tab",
        Some(b';') => ";",
        Some(b'|') => "|",
        Some(_) => "auto",
    }
}

struct AppState {
    cfg: CaelCsvConfig,
    cfg_writer: DebouncedConfigWriter<CaelCsvConfig>,
    localizer: Localizer,
    shared_language: Arc<Mutex<String>>,
    user_fonts: Arc<UserFontStore>,
    doc_version: u64,
    active_load_id: Arc<AtomicU64>,
    active_query_id: Arc<AtomicU64>,
    active_profile_id: Arc<AtomicU64>,
    current_doc: Option<DocumentBacking>,
    current_path: Option<PathBuf>,
    current_display_name: String,
    delimiter_override: Option<u8>,
    has_header: bool,
    filtered_indices: Option<Arc<Vec<u32>>>,
    last_query_id: u64,
    last_query_params: QueryParams,
    pending_focus_target: Option<PendingFocus>,
    pending_cli_path: Option<PathBuf>,
    pending_dialogs: PendingDialogGuard<PendingAction>,
    watcher: Option<FileWatcher>,
    last_saved_fp: Option<ContentFingerprint>,
    external_conflict: bool,
    external_missing: bool,
    ui_ready: bool,
}

impl AppState {
    fn emit(&self, webview: &WebView, event_name: &str, payload: &serde_json::Value) {
        let json_payload = safe_json_for_script_tag(payload);
        let safe_name = safe_json_for_script_tag(&event_name);
        let script =
            format!("window.__CAEL_CSV_ON__&&window.__CAEL_CSV_ON__({safe_name},{json_payload});");
        let _ = webview.evaluate_script(&script);
    }

    fn emit_error(&self, webview: &WebView, title: &str, message: &str, detail: Option<&str>) {
        self.emit(
            webview,
            "notice",
            &json!({
                "level": "error",
                "title": strip_bidi_controls(title),
                "message": strip_bidi_controls(message),
                "detail": detail.map(strip_bidi_controls),
            }),
        );
    }

    fn emit_notice(&self, webview: &WebView, level: &str, title: &str, message: &str) {
        self.emit(
            webview,
            "notice",
            &json!({
                "level": level,
                "title": strip_bidi_controls(title),
                "message": strip_bidi_controls(message),
            }),
        );
    }

    fn emit_config(&self, webview: &WebView) {
        let system_dark = windows_assoc::is_system_dark_mode();
        let eff_theme = effective_theme_str(self.cfg.theme_mode, system_dark);
        let theme_catalog = themes::load_themes(&APP_META);
        let theme_css = themes::render_theme_style_payload(
            &APP_META,
            &self.cfg.color_theme,
            &self.cfg.accent_light,
            &self.cfg.accent_dark,
        );
        self.emit(
            webview,
            "config_changed",
            &json!({
                "effectiveTheme": eff_theme,
                "themeMode": self.cfg.theme_mode_str(),
                "colorTheme": self.cfg.color_theme,
                "accentLight": self.cfg.accent_light,
                "accentDark": self.cfg.accent_dark,
                "uiFont": self.cfg.ui_font,
                "monoFont": self.cfg.mono_font,
                "themeCss": theme_css,
                "boostContrast": self.cfg.boost_contrast,
                "backdropBlur": self.cfg.backdrop_blur,
                "micaBackdrop": self.cfg.mica_backdrop,
                "matchTitlebarColor": self.cfg.match_titlebar_color,
                "gpuAcceleration": self.cfg.gpu_acceleration,
                "alwaysOnTop": self.cfg.always_on_top,
                "showMemoryMetrics": self.cfg.show_memory_metrics,
                "hasHeaderDefault": self.cfg.has_header_default,
                "zoomPercent": self.cfg.zoom_percent,
                "language": self.cfg.language,
                "isRegistered": windows_assoc::is_registered(&APP_META),
                "themes": theme_catalog.themes,
                "themeWarnings": theme_catalog.warnings,
            }),
        );
    }

    fn apply_appearance(&self, window: &Window, webview: &WebView) {
        let system_dark = windows_assoc::is_system_dark_mode();
        let rgb = apply_window_appearance(
            window_hwnd(window),
            &APP_META,
            self.cfg.theme_mode,
            &self.cfg.color_theme,
            system_dark,
            self.cfg.match_titlebar_color,
            self.cfg.mica_backdrop,
        );
        let _ = webview.set_background_color((rgb.0, rgb.1, rgb.2, 255));
        #[cfg(target_os = "windows")]
        {
            window.set_theme(Some(match self.cfg.theme_mode {
                ThemeMode::Light => tao::window::Theme::Light,
                ThemeMode::Dark => tao::window::Theme::Dark,
                ThemeMode::System => {
                    if effective_dark(self.cfg.theme_mode, system_dark) {
                        tao::window::Theme::Dark
                    } else {
                        tao::window::Theme::Light
                    }
                }
            }));
        }
    }

    fn find_next_match(
        &self,
        needle: &str,
        column: Option<usize>,
        case_sensitive: bool,
        whole_cell: bool,
        from: Option<(usize, usize)>,
        backwards: bool,
    ) -> Option<(usize, usize, bool)> {
        if needle.is_empty() {
            return None;
        }
        let doc = self.current_doc.as_ref()?;
        let total_view = self
            .filtered_indices
            .as_ref()
            .map_or_else(|| doc.data_row_count(), |v| v.len());
        let col_count = match doc {
            DocumentBacking::Indexed(d) => d.col_count,
            DocumentBacking::Editable(t) => t.read().unwrap_or_else(|e| e.into_inner()).col_count,
        };
        if total_view == 0 || col_count == 0 {
            return None;
        }
        let (c_lo, c_hi) = match column {
            Some(c) if c < col_count => (c, c + 1),
            Some(_) => return None,
            None => (0, col_count),
        };

        let fetch_batch = |start: usize, end: usize| -> Vec<Vec<String>> {
            match self.filtered_indices.as_ref() {
                Some(indices) => doc.read_data_rows_by_indices(&indices[start..end]),
                None => doc.row_slice(start, end - start),
            }
        };

        const BATCH: usize = 512;

        if !backwards {
            let (start_r, after_c) = match from {
                Some((r, c)) if r < total_view => (r, Some(c)),
                _ => (0, None),
            };
            // Pass 1: [start_r .. total_view)
            let mut pos = start_r;
            while pos < total_view {
                let end = (pos + BATCH).min(total_view);
                let rows = fetch_batch(pos, end);
                for (offset, row) in rows.iter().enumerate() {
                    let vr = pos + offset;
                    let first_c = if vr == start_r {
                        after_c.map_or(c_lo, |c| (c + 1).max(c_lo))
                    } else {
                        c_lo
                    };
                    for c in first_c..c_hi {
                        let cell = row.get(c).map(String::as_str).unwrap_or("");
                        if cell_matches_find(cell, needle, case_sensitive, whole_cell) {
                            return Some((vr, c, false));
                        }
                    }
                }
                pos = end;
            }
            // Pass 2 (wrap): [0 ..= start_r]
            let wrap_end = (start_r + 1).min(total_view);
            let mut pos = 0;
            while pos < wrap_end {
                let end = (pos + BATCH).min(wrap_end);
                let rows = fetch_batch(pos, end);
                for (offset, row) in rows.iter().enumerate() {
                    let vr = pos + offset;
                    let last_c = if vr == start_r {
                        match after_c {
                            Some(c) => (c + 1).min(c_hi),
                            None => c_lo,
                        }
                    } else {
                        c_hi
                    };
                    for c in c_lo..last_c {
                        let cell = row.get(c).map(String::as_str).unwrap_or("");
                        if cell_matches_find(cell, needle, case_sensitive, whole_cell) {
                            return Some((vr, c, true));
                        }
                    }
                }
                pos = end;
            }
            None
        } else {
            let (start_r, before_c) = match from {
                Some((r, c)) if r < total_view => (r, Some(c)),
                _ => (total_view - 1, None),
            };
            // Pass 1 (reverse): [0 ..= start_r]
            let mut end = start_r + 1;
            while end > 0 {
                let pos = end.saturating_sub(BATCH);
                let rows = fetch_batch(pos, end);
                for (offset, row) in rows.iter().enumerate().rev() {
                    let vr = pos + offset;
                    let hi = if vr == start_r {
                        before_c.map_or(c_hi, |c| c.min(c_hi))
                    } else {
                        c_hi
                    };
                    for c in (c_lo..hi).rev() {
                        let cell = row.get(c).map(String::as_str).unwrap_or("");
                        if cell_matches_find(cell, needle, case_sensitive, whole_cell) {
                            return Some((vr, c, false));
                        }
                    }
                }
                end = pos;
            }
            // Pass 2 (wrap reverse): [start_r .. total_view)
            let mut end = total_view;
            while end > start_r {
                let pos = end.saturating_sub(BATCH).max(start_r);
                let rows = fetch_batch(pos, end);
                for (offset, row) in rows.iter().enumerate().rev() {
                    let vr = pos + offset;
                    let lo = if vr == start_r {
                        before_c.map_or(c_hi, |c| c.max(c_lo))
                    } else {
                        c_lo
                    };
                    for c in (lo..c_hi).rev() {
                        let cell = row.get(c).map(String::as_str).unwrap_or("");
                        if cell_matches_find(cell, needle, case_sensitive, whole_cell) {
                            return Some((vr, c, true));
                        }
                    }
                }
                end = pos;
            }
            None
        }
    }

    fn emit_find_match(
        &self,
        webview: &WebView,
        doc_version: u64,
        query_id: u64,
        found: Option<(usize, usize, bool)>,
    ) {
        match found {
            Some((view_row, col, wrapped)) => {
                self.emit(
                    webview,
                    "find_match_result",
                    &json!({
                        "doc_version": doc_version,
                        "query_id": query_id,
                        "found": true,
                        "view_row": view_row,
                        "col": col,
                        "wrapped": wrapped,
                    }),
                );
            }
            None => {
                self.emit(
                    webview,
                    "find_match_result",
                    &json!({
                        "doc_version": doc_version,
                        "query_id": query_id,
                        "found": false,
                    }),
                );
            }
        }
    }

    fn is_dirty(&self) -> bool {
        self.current_doc
            .as_ref()
            .is_some_and(DocumentBacking::is_dirty)
    }

    fn is_untitled(&self) -> bool {
        self.current_doc
            .as_ref()
            .is_some_and(DocumentBacking::is_untitled)
    }

    fn is_editable(&self) -> bool {
        self.current_doc
            .as_ref()
            .is_some_and(DocumentBacking::is_editable)
    }

    fn update_window_title(&self, window: &Window) {
        if self.current_doc.is_none() && self.current_path.is_none() {
            window.set_title(APP_META.display_name);
            return;
        }
        let name = if self.current_display_name.is_empty() {
            "table.csv"
        } else {
            &self.current_display_name
        };
        if self.is_dirty() {
            window.set_title(&format!("● {name} - {}", APP_META.display_name));
        } else {
            window.set_title(&format!("{} - {name}", APP_META.display_name));
        }
    }

    fn clear_conflict(&mut self, webview: &WebView) {
        if self.external_conflict || self.external_missing {
            self.external_conflict = false;
            self.external_missing = false;
            self.emit(
                webview,
                "external_conflict",
                &json!({ "conflict": false, "missing": false, "read_only_reload": false }),
            );
        }
    }

    fn ensure_editable(&mut self, webview: &WebView) -> Option<Arc<RwLock<EditableTable>>> {
        match self.current_doc.clone()? {
            DocumentBacking::Editable(t) => Some(t),
            DocumentBacking::Indexed(doc) => {
                if let Some(reason) = doc.read_only_reason() {
                    let msg = self
                        .localizer
                        .t_fmt("caelcsv.dialog.read_only_message", &[("reason", &reason)]);
                    self.emit_notice(
                        webview,
                        "warning",
                        self.localizer.t("caelcsv.dialog.read_only_title"),
                        &msg,
                    );
                    return None;
                }
                match EditableTable::from_document(&doc) {
                    Ok(table) => {
                        let arc = Arc::new(RwLock::new(table));
                        // Drop the indexed CsvDocument (and its OS read handle) immediately.
                        self.current_doc = Some(DocumentBacking::Editable(Arc::clone(&arc)));
                        Some(arc)
                    }
                    Err(err) => {
                        self.emit_error(
                            webview,
                            self.localizer.t("caelcsv.dialog.cannot_edit_title"),
                            &err.to_string(),
                            None,
                        );
                        None
                    }
                }
            }
        }
    }

    fn start_untitled(&mut self, window: &Window, webview: &WebView) {
        self.doc_version = self.doc_version.wrapping_add(1).max(1);
        let version = self.doc_version;
        self.active_load_id.store(version, Ordering::Relaxed);
        self.active_query_id.fetch_add(1, Ordering::Relaxed);
        self.active_profile_id.fetch_add(1, Ordering::Relaxed);
        self.pending_dialogs.clear();

        if let Some(w) = self.watcher.as_mut() {
            w.clear();
        }
        self.last_saved_fp = None;
        self.external_conflict = false;
        self.external_missing = false;
        self.delimiter_override = None;
        self.has_header = self.cfg.has_header_default;
        self.current_path = None;
        self.filtered_indices = None;
        self.last_query_id = 0;
        self.last_query_params = QueryParams::default();
        self.pending_focus_target = None;

        let table = EditableTable::new_untitled(b',', self.has_header);
        let summary = table.summary();
        self.current_display_name = summary.display_name.clone();
        self.current_doc = Some(DocumentBacking::Editable(Arc::new(RwLock::new(table))));
        self.update_window_title(window);

        self.emit(
            webview,
            "external_conflict",
            &json!({ "conflict": false, "missing": false, "read_only_reload": false }),
        );
        self.emit(
            webview,
            "doc_loaded",
            &json!({
                "doc_version": version,
                "query_id": 0,
                "delimiter_override": "auto",
                "summary": summary,
            }),
        );
    }

    fn save_document(
        &mut self,
        window: &Window,
        webview: &WebView,
        save_as: bool,
    ) -> Result<bool, String> {
        let Some(table_arc) = self.ensure_editable(webview) else {
            return Ok(false);
        };

        let (bytes, existing_path, expected_parent, default_ext, suggested_name) = {
            let t = table_arc.read().unwrap_or_else(|e| e.into_inner());
            let bytes = t
                .serialize_bytes()
                .map_err(|e| strip_bidi_controls(&e.to_string()))?;
            let ext = t.default_extension().to_string();
            let suggested = t
                .path
                .as_ref()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .map(strip_bidi_controls)
                .unwrap_or_else(|| format!("untitled.{ext}"));
            (
                bytes,
                t.path.clone(),
                t.expected_parent.clone(),
                ext,
                suggested,
            )
        };

        let (target_path, exp_parent, is_save_as_mode) = match existing_path {
            Some(path) if !save_as => (path, expected_parent, false),
            _ => {
                let picked = rfd::FileDialog::new()
                    .set_title(self.localizer.t("caelcsv.dialog.save_title"))
                    .set_file_name(&suggested_name)
                    .add_filter(
                        self.localizer.t("caelcsv.dialog.filter_delimited"),
                        &["csv", "tsv", "txt"],
                    )
                    .add_filter(self.localizer.t("caelcsv.dialog.filter_all"), &["*"])
                    .save_file();
                let Some(path) = picked else {
                    return Ok(false);
                };
                (path, None, true)
            }
        };

        // Pre-arm self-save fingerprint BEFORE writing so the file watcher never races.
        let prev_fp = self.last_saved_fp;
        let pre_fp = compute_fingerprint(&bytes);
        self.last_saved_fp = Some(pre_fp);

        match save_bytes_to_target(
            &bytes,
            &target_path,
            exp_parent.as_deref(),
            is_save_as_mode,
            &default_ext,
        ) {
            Ok((written_path, fp)) => {
                self.last_saved_fp = Some(fp);
                let byte_len = bytes.len() as u64;
                let summary = {
                    let mut t = table_arc.write().unwrap_or_else(|e| e.into_inner());
                    t.mark_saved_at(written_path.clone(), byte_len);
                    t.summary()
                };
                let path_changed = self.current_path.as_deref() != Some(written_path.as_path());
                self.current_path = Some(written_path.clone());
                self.current_display_name = summary.display_name.clone();
                if path_changed {
                    if let Some(w) = self.watcher.as_mut() {
                        let _ = w.watch(&written_path);
                    }
                }
                self.clear_conflict(webview);
                self.record_recent(webview, &written_path);
                self.update_window_title(window);
                self.emit(
                    webview,
                    "doc_saved",
                    &json!({
                        "doc_version": self.doc_version,
                        "summary": summary,
                    }),
                );
                let saved_toast = self.localizer.t_fmt(
                    "caelcsv.toast.saved",
                    &[("name", summary.display_name.as_str())],
                );
                self.emit(webview, "toast", &json!({ "message": saved_toast }));
                Ok(true)
            }
            Err(err) => {
                self.last_saved_fp = prev_fp;
                let msg = strip_bidi_controls(&err.to_string());
                self.emit_error(
                    webview,
                    self.localizer.t("caelcsv.dialog.save_failed_title"),
                    &msg,
                    None,
                );
                Err(msg)
            }
        }
    }

    fn guard_dirty_then(
        &mut self,
        proxy: &EventLoopProxy<UserEvent>,
        window: &Window,
        webview: &WebView,
        action: DeferredAction,
    ) {
        if !self.is_dirty() {
            self.execute_deferred_action(proxy, window, webview, action);
            return;
        }
        let closing = matches!(action, DeferredAction::CloseWindow);
        let id = self.pending_dialogs.alloc_id();
        self.pending_dialogs
            .set(id, self.doc_version, 0, PendingAction::UnsavedThen(action));
        let name = if self.current_display_name.is_empty() {
            "Untitled.csv"
        } else {
            &self.current_display_name
        };
        let spec = AppDialogSpec::unsaved_changes_i18n(&self.localizer, id, name, closing);
        self.emit(webview, "app_dialog", &json!(spec));
    }

    fn execute_deferred_action(
        &mut self,
        proxy: &EventLoopProxy<UserEvent>,
        window: &Window,
        webview: &WebView,
        action: DeferredAction,
    ) {
        match action {
            DeferredAction::NewUntitled => {
                self.start_untitled(window, webview);
            }
            DeferredAction::OpenDialog => {
                if let Some(picked) = rfd::FileDialog::new()
                    .set_title(self.localizer.t("caelcsv.dialog.open_title"))
                    .add_filter(
                        self.localizer.t("caelcsv.dialog.filter_delimited"),
                        &["csv", "tsv", "txt"],
                    )
                    .add_filter(self.localizer.t("caelcsv.dialog.filter_all"), &["*"])
                    .pick_file()
                {
                    let has_header = self.cfg.has_header_default;
                    self.start_load(proxy, webview, window, picked, None, has_header);
                }
            }
            DeferredAction::OpenPath(path) | DeferredAction::ExternalOpen(path) => {
                let has_header = self.cfg.has_header_default;
                self.start_load(proxy, webview, window, path, None, has_header);
            }
            DeferredAction::Reload => {
                if let Some(path) = self.current_path.clone() {
                    self.start_load(
                        proxy,
                        webview,
                        window,
                        path,
                        self.delimiter_override,
                        self.has_header,
                    );
                }
            }
            DeferredAction::SetDelimiter(delim_override) => {
                if let Some(path) = self.current_path.clone() {
                    self.start_load(
                        proxy,
                        webview,
                        window,
                        path,
                        delim_override,
                        self.has_header,
                    );
                }
            }
            DeferredAction::SetHasHeader(has_header) => {
                if let Some(path) = self.current_path.clone() {
                    self.start_load(
                        proxy,
                        webview,
                        window,
                        path,
                        self.delimiter_override,
                        has_header,
                    );
                }
            }
            DeferredAction::CloseWindow => {
                let _ = proxy.send_event(UserEvent::ForceClose);
            }
        }
    }

    fn apply_column_shift_to_query(&mut self, shift: ColumnShift) {
        self.last_query_params.filter_column =
            shift_col_index(self.last_query_params.filter_column, shift);
        self.last_query_params.sort_column =
            shift_col_index(self.last_query_params.sort_column, shift);
    }

    fn trigger_internal_requery(
        &mut self,
        proxy: &EventLoopProxy<UserEvent>,
        webview: &WebView,
        focus: Option<PendingFocus>,
    ) {
        self.last_query_id = self.last_query_id.wrapping_add(1).max(1);
        let qid = self.last_query_id;
        let params = self.last_query_params.clone();
        self.pending_focus_target = focus;
        self.start_query(proxy, webview, self.doc_version, qid, params);
    }

    fn emit_table_mutated(
        &self,
        window: &Window,
        webview: &WebView,
        kind: &str,
        summary: &DocumentSummary,
        focus_view_row: Option<usize>,
        focus_col: Option<usize>,
    ) {
        self.update_window_title(window);
        let total_view = self
            .filtered_indices
            .as_ref()
            .map_or(summary.data_row_count, |v| v.len());
        self.emit(
            webview,
            "table_mutated",
            &json!({
                "doc_version": self.doc_version,
                "query_id": self.last_query_id,
                "kind": kind,
                "total_view": total_view,
                "focus_view_row": focus_view_row,
                "focus_col": focus_col,
                "filter_column": self.last_query_params.filter_column,
                "sort_column": self.last_query_params.sort_column,
                "sort_desc": self.last_query_params.sort_desc,
                "summary": summary,
            }),
        );
    }

    fn start_load(
        &mut self,
        proxy: &EventLoopProxy<UserEvent>,
        webview: &WebView,
        window: &Window,
        path: PathBuf,
        delimiter_override: Option<u8>,
        has_header: bool,
    ) {
        if let Err(err) = canonical_local_regular_file(&path) {
            self.emit_error(
                webview,
                self.localizer.t("caelcsv.dialog.cannot_open_title"),
                self.localizer.t("caelcsv.dialog.cannot_open_message"),
                Some(&format!("{err:?}")),
            );
            return;
        }

        self.doc_version = self.doc_version.wrapping_add(1).max(1);
        let version = self.doc_version;
        self.active_load_id.store(version, Ordering::Relaxed);
        self.active_query_id.fetch_add(1, Ordering::Relaxed);
        self.active_profile_id.fetch_add(1, Ordering::Relaxed);
        self.pending_dialogs.clear();
        self.delimiter_override = delimiter_override;
        self.has_header = has_header;
        self.current_path = Some(path.clone());
        self.filtered_indices = None;
        self.last_query_id = 0;
        self.last_query_params = QueryParams::default();
        self.pending_focus_target = None;
        self.external_conflict = false;
        self.external_missing = false;
        self.last_saved_fp = None;

        let display_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .map(sanitize_display_filename)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "table.csv".to_string());
        self.current_display_name = display_name.clone();
        window.set_title(&format!("{} - {display_name}", APP_META.display_name));

        self.emit(
            webview,
            "external_conflict",
            &json!({ "conflict": false, "missing": false, "read_only_reload": false }),
        );
        self.emit(
            webview,
            "load_started",
            &json!({
                "doc_version": version,
                "display_name": display_name,
            }),
        );

        let cancel = Arc::clone(&self.active_load_id);
        let tx = proxy.clone();
        let _ = std::thread::Builder::new()
            .name("caelcsv-indexer".to_string())
            .spawn(move || {
                let result = CsvDocument::open_cancellable(
                    &path,
                    delimiter_override,
                    has_header,
                    &cancel,
                    version,
                )
                .map(Arc::new);
                let _ = tx.send_event(UserEvent::LoadFinished {
                    doc_version: version,
                    result,
                });
            });
    }

    fn start_query(
        &mut self,
        proxy: &EventLoopProxy<UserEvent>,
        webview: &WebView,
        doc_version: u64,
        query_id: u64,
        params: QueryParams,
    ) {
        if doc_version != self.doc_version {
            return;
        }
        let Some(doc) = self.current_doc.clone() else {
            return;
        };
        self.active_query_id.store(query_id, Ordering::Relaxed);
        self.last_query_id = query_id;
        self.last_query_params = params.clone();

        if params.is_identity() {
            self.filtered_indices = None;
            let count = doc.data_row_count();
            let focus = self.pending_focus_target.take();
            let (focus_view_row, focus_col, move_dir) = match focus {
                Some(pf) if pf.data_idx < count => (Some(pf.data_idx), pf.col, pf.move_dir),
                _ => (None, None, None),
            };
            self.emit(
                webview,
                "query_ready",
                &json!({
                    "doc_version": doc_version,
                    "query_id": query_id,
                    "filtered_count": count,
                    "total_count": count,
                    "preserve_scroll": focus_view_row.is_some(),
                    "focus_view_row": focus_view_row,
                    "focus_col": focus_col,
                    "move_dir": move_dir,
                    "row_hidden_by_filter": false,
                    "filter_column": self.last_query_params.filter_column,
                    "sort_column": self.last_query_params.sort_column,
                    "sort_desc": self.last_query_params.sort_desc,
                }),
            );
            return;
        }

        self.emit(
            webview,
            "busy",
            &json!({
                "busy": true,
                "label": self.localizer.t("caelcsv.progress.filtering")
            }),
        );
        let cancel = Arc::clone(&self.active_query_id);
        let tx = proxy.clone();
        let _ = std::thread::Builder::new()
            .name("caelcsv-query".to_string())
            .spawn(move || {
                let result = doc.query(&params, &cancel, query_id);
                let _ = tx.send_event(UserEvent::QueryFinished {
                    doc_version,
                    query_id,
                    result,
                });
            });
    }

    fn send_row_slice(
        &self,
        webview: &WebView,
        doc_version: u64,
        query_id: u64,
        start: usize,
        count: usize,
    ) {
        if doc_version != self.doc_version || query_id != self.last_query_id {
            return;
        }
        let Some(doc) = self.current_doc.as_ref() else {
            return;
        };
        let clamped_count = count.min(MAX_ROW_SLICE);
        let (rows, row_nums, total_view) = match self.filtered_indices.as_ref() {
            Some(indices) => {
                let total = indices.len();
                let end = start.saturating_add(clamped_count).min(total);
                if start >= total {
                    (Vec::new(), Vec::new(), total)
                } else {
                    let slice = &indices[start..end];
                    let data = doc.read_data_rows_by_indices(slice);
                    let nums: Vec<usize> = slice.iter().map(|&i| i as usize + 1).collect();
                    (data, nums, total)
                }
            }
            None => {
                let total = doc.data_row_count();
                let data = doc.row_slice(start, clamped_count);
                let nums: Vec<usize> = (start..start + data.len()).map(|i| i + 1).collect();
                (data, nums, total)
            }
        };

        self.emit(
            webview,
            "rows_slice",
            &json!({
                "doc_version": doc_version,
                "query_id": query_id,
                "start": start,
                "total_view": total_view,
                "row_nums": row_nums,
                "rows": rows,
            }),
        );
    }

    fn map_view_to_data_row(&self, view_row: usize) -> Option<usize> {
        match self.filtered_indices.as_ref() {
            Some(indices) => indices.get(view_row).map(|&i| i as usize),
            None => Some(view_row),
        }
    }

    fn get_view_row(&self, doc: &DocumentBacking, view_row: usize) -> Option<Vec<String>> {
        let data_idx = self.map_view_to_data_row(view_row)?;
        doc.get_data_row(data_idx)
    }

    fn record_recent(&mut self, webview: &WebView, path: &Path) {
        let path_str = path.to_string_lossy().into_owned();
        self.cfg.record_recent_file(&path_str);
        let for_save = path_str.clone();
        self.cfg_writer.schedule(move |c| {
            c.record_recent_file(&for_save);
        });
        let recent_payload: Vec<serde_json::Value> = self
            .cfg
            .recent_files
            .iter()
            .map(|p| json!({ "path": p, "displayPath": strip_bidi_controls(p) }))
            .collect();
        self.emit(webview, "recent_files", &json!({ "files": recent_payload }));
    }

    fn handle_ipc(
        &mut self,
        raw: &str,
        proxy: &EventLoopProxy<UserEvent>,
        window: &Window,
        webview: &WebView,
    ) {
        let Some(msg) = parse_ipc_message(raw) else {
            return;
        };

        match msg {
            IncomingMessage::Ready => {
                self.ui_ready = true;
                if let Some(path) = self.pending_cli_path.take() {
                    let has_header = self.cfg.has_header_default;
                    self.start_load(proxy, webview, window, path, None, has_header);
                }
                if self.cfg.show_memory_metrics {
                    let m = sample_memory_metrics();
                    self.emit(webview, "memory_metrics", &json!(m));
                }
            }
            IncomingMessage::OpenDialog => {
                self.guard_dirty_then(proxy, window, webview, DeferredAction::OpenDialog);
            }
            IncomingMessage::OpenPath { path } => {
                self.guard_dirty_then(
                    proxy,
                    window,
                    webview,
                    DeferredAction::OpenPath(PathBuf::from(path)),
                );
            }
            IncomingMessage::NewUntitled => {
                self.guard_dirty_then(proxy, window, webview, DeferredAction::NewUntitled);
            }
            IncomingMessage::Save { doc_version } => {
                if doc_version == self.doc_version {
                    let _ = self.save_document(window, webview, false);
                }
            }
            IncomingMessage::SaveAs { doc_version } => {
                if doc_version == self.doc_version {
                    let _ = self.save_document(window, webview, true);
                }
            }
            IncomingMessage::Reload { doc_version } => {
                if doc_version == self.doc_version && self.current_path.is_some() {
                    self.guard_dirty_then(proxy, window, webview, DeferredAction::Reload);
                }
            }
            IncomingMessage::SetDelimiter {
                doc_version,
                delimiter,
            } => {
                if doc_version == self.doc_version {
                    let delim_override = if delimiter == "auto" {
                        None
                    } else {
                        parse_delimiter_choice(&delimiter)
                    };
                    if self.is_untitled() {
                        if let Some(DocumentBacking::Editable(t_arc)) = self.current_doc.clone() {
                            let new_delim = delim_override.unwrap_or(b',');
                            let summary = {
                                let mut t = t_arc.write().unwrap_or_else(|e| e.into_inner());
                                t.delimiter = new_delim;
                                t.summary()
                            };
                            self.delimiter_override = delim_override;
                            self.current_display_name = summary.display_name.clone();
                            self.emit_table_mutated(
                                window,
                                webview,
                                "delimiter",
                                &summary,
                                None,
                                None,
                            );
                        }
                    } else if self.current_path.is_some() {
                        self.guard_dirty_then(
                            proxy,
                            window,
                            webview,
                            DeferredAction::SetDelimiter(delim_override),
                        );
                    }
                }
            }
            IncomingMessage::SetHasHeader {
                doc_version,
                has_header,
            } => {
                if doc_version == self.doc_version {
                    if self.is_untitled() {
                        if let Some(DocumentBacking::Editable(t_arc)) = self.current_doc.clone() {
                            let (changed, summary) = {
                                let mut t = t_arc.write().unwrap_or_else(|e| e.into_inner());
                                let ch = t.toggle_has_header_in_memory(has_header);
                                (ch, t.summary())
                            };
                            if changed {
                                self.has_header = has_header;
                                self.emit_table_mutated(
                                    window,
                                    webview,
                                    "header_toggle",
                                    &summary,
                                    None,
                                    None,
                                );
                                if !self.last_query_params.is_identity() {
                                    self.trigger_internal_requery(proxy, webview, None);
                                }
                            }
                        }
                    } else if self.current_path.is_some() {
                        self.guard_dirty_then(
                            proxy,
                            window,
                            webview,
                            DeferredAction::SetHasHeader(has_header),
                        );
                    }
                }
            }
            IncomingMessage::RequestRows {
                doc_version,
                query_id,
                start,
                count,
            } => {
                self.send_row_slice(webview, doc_version, query_id, start, count);
            }
            IncomingMessage::Query {
                doc_version,
                query_id,
                filter_text,
                filter_column,
                sort_column,
                sort_desc,
                case_sensitive,
            } => {
                self.start_query(
                    proxy,
                    webview,
                    doc_version,
                    query_id,
                    QueryParams {
                        filter_text,
                        filter_column,
                        sort_column,
                        sort_desc,
                        case_sensitive,
                    },
                );
            }
            IncomingMessage::RequestProfile {
                doc_version,
                profile_id,
            } => {
                if doc_version != self.doc_version {
                    return;
                }
                let Some(doc) = self.current_doc.clone() else {
                    return;
                };
                self.active_profile_id.store(profile_id, Ordering::Relaxed);
                let cancel = Arc::clone(&self.active_profile_id);
                let tx = proxy.clone();
                let _ = std::thread::Builder::new()
                    .name("caelcsv-profiler".to_string())
                    .spawn(move || {
                        let result = doc.profile_columns(&cancel, profile_id);
                        let _ = tx.send_event(UserEvent::ProfileFinished {
                            doc_version,
                            profile_id,
                            result,
                        });
                    });
            }
            IncomingMessage::CopyCell {
                doc_version,
                query_id,
                view_row,
                col,
                safe,
            } => {
                if doc_version != self.doc_version || query_id != self.last_query_id {
                    return;
                }
                if let Some(doc) = self.current_doc.as_ref() {
                    if let Some(row) = self.get_view_row(doc, view_row) {
                        let raw = row.get(col).map(String::as_str).unwrap_or("");
                        let text = if safe {
                            format_safe_cell(raw)
                        } else {
                            raw.to_string()
                        };
                        let label = if safe {
                            self.localizer.t("caelcsv.toast.copied_cell_safe")
                        } else {
                            self.localizer.t("caelcsv.toast.copied_cell_raw")
                        };
                        self.emit(
                            webview,
                            "clipboard_write",
                            &json!({ "text": text, "toast": label }),
                        );
                    }
                }
            }
            IncomingMessage::CopyRow {
                doc_version,
                query_id,
                view_row,
                safe,
            } => {
                if doc_version != self.doc_version || query_id != self.last_query_id {
                    return;
                }
                if let Some(doc) = self.current_doc.as_ref() {
                    if let Some(row) = self.get_view_row(doc, view_row) {
                        let text = if safe {
                            format_safe_csv_row(&row)
                        } else {
                            format_delimited_row(&row, doc.delimiter())
                        };
                        let toast = if safe {
                            self.localizer.t("caelcsv.toast.copied_row_safe")
                        } else {
                            self.localizer.t("caelcsv.toast.copied_row_raw")
                        };
                        self.emit(
                            webview,
                            "clipboard_write",
                            &json!({ "text": text, "toast": toast }),
                        );
                    }
                }
            }
            IncomingMessage::ExportCsv {
                doc_version,
                query_id,
            } => {
                if doc_version != self.doc_version || query_id != self.last_query_id {
                    return;
                }
                let Some(doc_backing) = self.current_doc.clone() else {
                    return;
                };
                let suggested = self
                    .current_path
                    .as_ref()
                    .and_then(|p| p.file_stem())
                    .and_then(|s| s.to_str())
                    .map(|stem| format!("{}-export.csv", strip_bidi_controls(stem)))
                    .unwrap_or_else(|| "export.csv".to_string());
                if let Some(target) = rfd::FileDialog::new()
                    .set_title(self.localizer.t("caelcsv.dialog.export_title"))
                    .set_file_name(&suggested)
                    .add_filter(self.localizer.t("caelcsv.dialog.filter_csv"), &["csv"])
                    .save_file()
                {
                    let indices = self.filtered_indices.clone();
                    let tx = proxy.clone();
                    self.emit(
                        webview,
                        "busy",
                        &json!({ "busy": true, "label": self.localizer.t("caelcsv.progress.exporting") }),
                    );
                    let _ = std::thread::Builder::new()
                        .name("caelcsv-export".to_string())
                        .spawn(move || {
                            let res = match doc_backing {
                                DocumentBacking::Indexed(doc) => export_filtered_csv_default(
                                    &doc,
                                    indices.as_deref().map(Vec::as_slice),
                                    &target,
                                ),
                                DocumentBacking::Editable(t_arc) => {
                                    let t = t_arc.read().unwrap_or_else(|e| e.into_inner());
                                    let headers = if t.has_header && !t.headers.is_empty() {
                                        Some(t.headers.as_slice())
                                    } else {
                                        None
                                    };
                                    let total = match indices.as_deref() {
                                        Some(idxs) => idxs.len(),
                                        None => t.data_row_count(),
                                    };
                                    export_rows_as_safe_csv(
                                        headers,
                                        total,
                                        |pos, end| match indices.as_deref() {
                                            Some(idxs) => {
                                                Ok(t.read_data_rows_by_indices(&idxs[pos..end]))
                                            }
                                            None => Ok(t.row_slice(pos, end - pos)),
                                        },
                                        &target,
                                        None,
                                        MAX_FILE_BYTES,
                                    )
                                }
                            }
                            .map_err(|e| strip_bidi_controls(&e.to_string()));
                            let _ = tx.send_event(UserEvent::ExportFinished {
                                doc_version,
                                result: res,
                            });
                        });
                }
            }
            IncomingMessage::SetConfig { key, value } => {
                let mut appearance_changed = false;
                let mut metrics_toggled_on = false;
                match key.as_str() {
                    "themeMode" => {
                        if let Some(s) = value.as_str() {
                            let mode = match s {
                                "light" => ThemeMode::Light,
                                "dark" => ThemeMode::Dark,
                                _ => ThemeMode::System,
                            };
                            self.cfg.theme_mode = mode;
                            self.cfg_writer.schedule(move |c| c.theme_mode = mode);
                            appearance_changed = true;
                        }
                    }
                    "colorTheme" => {
                        if let Some(s) = value.as_str() {
                            let id = themes::sanitize_theme_id(s);
                            self.cfg.color_theme = id.clone();
                            self.cfg_writer.schedule(move |c| c.color_theme = id);
                            appearance_changed = true;
                        }
                    }
                    "accentLight" => {
                        if let Some(s) = value.as_str() {
                            let val = themes::sanitize_accent_pref(s);
                            self.cfg.accent_light = val.clone();
                            self.cfg_writer.schedule(move |c| c.accent_light = val);
                            appearance_changed = true;
                        }
                    }
                    "accentDark" => {
                        if let Some(s) = value.as_str() {
                            let val = themes::sanitize_accent_pref(s);
                            self.cfg.accent_dark = val.clone();
                            self.cfg_writer.schedule(move |c| c.accent_dark = val);
                            appearance_changed = true;
                        }
                    }
                    "uiFont" => {
                        if let Some(s) = value.as_str() {
                            let font = sanitize_font_pref(s);
                            self.cfg.ui_font = font.clone();
                            self.cfg_writer.schedule(move |c| c.ui_font = font);
                        }
                    }
                    "monoFont" => {
                        if let Some(s) = value.as_str() {
                            let font = sanitize_font_pref(s);
                            self.cfg.mono_font = font.clone();
                            self.cfg_writer.schedule(move |c| c.mono_font = font);
                        }
                    }
                    "boostContrast" => {
                        if let Some(b) = value.as_bool() {
                            self.cfg.boost_contrast = b;
                            self.cfg_writer.schedule(move |c| c.boost_contrast = b);
                        }
                    }
                    "backdropBlur" => {
                        if let Some(b) = value.as_bool() {
                            self.cfg.backdrop_blur = b;
                            self.cfg_writer.schedule(move |c| c.backdrop_blur = b);
                        }
                    }
                    "micaBackdrop" => {
                        if let Some(b) = value.as_bool() {
                            self.cfg.mica_backdrop = b;
                            self.cfg_writer.schedule(move |c| c.mica_backdrop = b);
                            appearance_changed = true;
                        }
                    }
                    "matchTitlebarColor" => {
                        if let Some(b) = value.as_bool() {
                            self.cfg.match_titlebar_color = b;
                            self.cfg_writer
                                .schedule(move |c| c.match_titlebar_color = b);
                            appearance_changed = true;
                        }
                    }
                    "gpuAcceleration" => {
                        if let Some(b) = value.as_bool() {
                            self.cfg.gpu_acceleration = b;
                            self.cfg_writer.schedule(move |c| c.gpu_acceleration = b);
                        }
                    }
                    "alwaysOnTop" => {
                        if let Some(b) = value.as_bool() {
                            self.cfg.always_on_top = b;
                            window.set_always_on_top(b);
                            self.cfg_writer.schedule(move |c| c.always_on_top = b);
                        }
                    }
                    "showMemoryMetrics" => {
                        if let Some(b) = value.as_bool() {
                            self.cfg.show_memory_metrics = b;
                            metrics_toggled_on = b;
                            self.cfg_writer.schedule(move |c| c.show_memory_metrics = b);
                        }
                    }
                    "hasHeaderDefault" => {
                        if let Some(b) = value.as_bool() {
                            self.cfg.has_header_default = b;
                            self.cfg_writer.schedule(move |c| c.has_header_default = b);
                        }
                    }
                    "zoomPercent" => {
                        if let Some(n) = value.as_u64() {
                            let z = (n as u32).clamp(50, 250);
                            self.cfg.zoom_percent = z;
                            self.cfg_writer.schedule(move |c| c.zoom_percent = z);
                        }
                    }
                    _ => {}
                }
                if appearance_changed {
                    self.apply_appearance(window, webview);
                }
                self.emit_config(webview);
                if metrics_toggled_on {
                    let m = sample_memory_metrics();
                    self.emit(webview, "memory_metrics", &json!(m));
                }
            }
            IncomingMessage::CycleThemeMode => {
                let mode = self.cfg.cycle_theme_mode();
                self.cfg_writer.schedule(move |c| c.theme_mode = mode);
                self.apply_appearance(window, webview);
                self.emit_config(webview);
            }
            IncomingMessage::ToggleAlwaysOnTop => {
                let mut cur = self.cfg.always_on_top;
                let next = toggle_always_on_top(window, &mut cur);
                self.cfg.always_on_top = next;
                self.cfg_writer.schedule(move |c| c.always_on_top = next);
                self.emit_config(webview);
            }
            IncomingMessage::CheckUpdates => {
                use std::sync::atomic::{AtomicBool, Ordering};
                static UPDATE_CHECK_INFLIGHT: AtomicBool = AtomicBool::new(false);
                struct Guard;
                impl Drop for Guard {
                    fn drop(&mut self) {
                        UPDATE_CHECK_INFLIGHT.store(false, Ordering::Release);
                    }
                }
                if UPDATE_CHECK_INFLIGHT.swap(true, Ordering::AcqRel) {
                    return;
                }
                let tx = proxy.clone();
                let spawned = std::thread::Builder::new()
                    .name("caelcsv-updater".to_string())
                    .spawn(move || {
                        let _guard = Guard;
                        let res = updater::check_for_updates(&APP_META, APP_VERSION);
                        let _ = tx.send_event(UserEvent::UpdateFinished(res));
                    });
                if spawned.is_err() {
                    UPDATE_CHECK_INFLIGHT.store(false, Ordering::Release);
                }
            }
            IncomingMessage::OpenExternal { url } => {
                let trimmed = url.trim();
                let lower = trimmed.to_ascii_lowercase();
                let scheme_ok = lower.starts_with("http://")
                    || lower.starts_with("https://")
                    || lower.starts_with("mailto:");
                if !scheme_ok
                    || trimmed.chars().any(|c| c.is_control())
                    || cael_core::util::contains_bidi_control(trimmed)
                {
                    self.emit_error(
                        webview,
                        self.localizer.t("caelcsv.dialog.external_blocked_title"),
                        self.localizer.t("caelcsv.dialog.external_blocked_message"),
                        None,
                    );
                    return;
                }
                let id = self.pending_dialogs.alloc_id();
                self.pending_dialogs.set(
                    id,
                    self.doc_version,
                    0,
                    PendingAction::OpenExternalUrl(trimmed.to_string()),
                );
                let spec = AppDialogSpec::confirm_external_link_i18n(&self.localizer, id, trimmed);
                self.emit(webview, "app_dialog", &json!(spec));
            }
            IncomingMessage::RegisterAssoc { register } => {
                let res = if register {
                    windows_assoc::register(&APP_META)
                } else {
                    windows_assoc::unregister(&APP_META)
                };
                match res {
                    Ok(()) => {
                        self.emit_config(webview);
                        let msg = if register {
                            self.localizer.t("caelcsv.toast.assoc_registered")
                        } else {
                            self.localizer.t("caelcsv.toast.assoc_removed")
                        };
                        self.emit(webview, "toast", &json!({ "message": msg }));
                    }
                    Err(e) => {
                        self.emit_error(
                            webview,
                            self.localizer.t("caelcsv.dialog.assoc_error_title"),
                            &e,
                            None,
                        );
                    }
                }
            }
            IncomingMessage::OpenDefaultApps => {
                let _ = windows_assoc::open_default_apps_settings();
            }
            IncomingMessage::OpenConfigDir => {
                let dir = APP_META.config_dir();
                let base = dir.parent().and_then(Path::parent);
                let open_res = ensure_safe_dir_with_base(base, &dir)
                    .and_then(|()| windows_assoc::open_folder(&dir));
                if let Err(err) = open_res {
                    self.emit_notice(
                        webview,
                        "warning",
                        self.localizer.t("common.dialog.notice_title"),
                        &err,
                    );
                }
            }
            IncomingMessage::ListFonts => {
                let p = proxy.clone();
                let _ = std::thread::Builder::new()
                    .name("caelcsv-fonts".to_string())
                    .spawn(move || {
                        let fonts = list_system_fonts();
                        let _ = p.send_event(UserEvent::FontsListed(fonts));
                    });
            }
            IncomingMessage::OpenThemesFolder => {
                let dir = APP_META.themes_dir();
                let open_res = cael_core::util::ensure_safe_dir(&dir)
                    .and_then(|()| windows_assoc::open_folder(&dir));
                if let Err(err) = open_res {
                    self.emit_notice(
                        webview,
                        "warning",
                        self.localizer.t("common.dialog.notice_title"),
                        &err,
                    );
                }
            }
            IncomingMessage::ReloadThemes => {
                themes::invalidate_themes_cache();
                let theme_catalog = themes::load_themes(&APP_META);
                let theme_css = themes::render_theme_style_payload(
                    &APP_META,
                    &self.cfg.color_theme,
                    &self.cfg.accent_light,
                    &self.cfg.accent_dark,
                );
                self.apply_appearance(window, webview);
                self.emit(
                    webview,
                    "themes_reloaded",
                    &json!({
                        "themes": theme_catalog.themes,
                        "themeWarnings": theme_catalog.warnings,
                        "themeCss": theme_css,
                    }),
                );
                let toast_msg = self.localizer.t("common.prefs.theme.reloaded");
                self.emit(webview, "toast", &json!({ "message": toast_msg }));
            }
            IncomingMessage::ExportTheme => {
                let (suggested, css) =
                    themes::build_export_theme_css(&APP_META, &self.cfg.color_theme);
                let dir = APP_META.themes_dir();
                let mut dialog = rfd::FileDialog::new()
                    .add_filter("CSS", &["css"])
                    .set_file_name(&suggested);
                if cael_core::util::ensure_safe_dir(&dir).is_ok() {
                    dialog = dialog.set_directory(&dir);
                }
                if let Some(target) = dialog.save_file() {
                    match themes::write_exported_theme_atomic(&target, &css) {
                        Ok(()) => {
                            let fname = target
                                .to_string_lossy()
                                .rsplit(['/', '\\'])
                                .next()
                                .map(strip_bidi_controls)
                                .unwrap_or_else(|| suggested.clone());
                            let toast_msg = self
                                .localizer
                                .t_fmt("common.prefs.theme.exported", &[("file", fname.as_str())]);
                            self.emit(webview, "toast", &json!({ "message": toast_msg }));
                        }
                        Err(err) => {
                            self.emit_notice(
                                webview,
                                "warning",
                                self.localizer.t("common.dialog.notice_title"),
                                &err,
                            );
                        }
                    }
                }
            }
            IncomingMessage::ReloadFonts => {
                let payload = self
                    .user_fonts
                    .reload(&APP_META.fonts_dir(), &AppMeta::shared_fonts_dir());
                self.emit(webview, "user_fonts_updated", &json!(payload));
                let toast_msg = self.localizer.t("common.prefs.font.reloaded");
                self.emit(webview, "toast", &json!({ "message": toast_msg }));
            }
            IncomingMessage::OpenFontsFolder => {
                let dir = APP_META.fonts_dir();
                let open_res = cael_core::util::ensure_safe_dir(&dir)
                    .and_then(|()| windows_assoc::open_folder(&dir));
                if let Err(err) = open_res {
                    self.emit_notice(
                        webview,
                        "warning",
                        self.localizer.t("common.dialog.notice_title"),
                        &err,
                    );
                }
            }
            IncomingMessage::SetLanguage { language } => {
                let next_lang = sanitize_config_language(&language);
                self.cfg.language = next_lang.clone();
                if let Ok(mut guard) = self.shared_language.lock() {
                    *guard = next_lang.clone();
                }
                self.cfg_writer.schedule(move |c| {
                    c.language = next_lang;
                });
                let (new_localizer, i18n_payload) = load_runtime_i18n(&self.cfg.language);
                let lang_label = i18n_payload
                    .available_locales
                    .iter()
                    .find(|s| s.code == i18n_payload.active_locale)
                    .map(|s| s.native_name.clone())
                    .unwrap_or_else(|| i18n_payload.active_locale.clone());
                self.localizer = new_localizer;
                self.emit_config(webview);
                self.emit(webview, "i18n_updated", &json!({ "i18n": i18n_payload }));
                let toast_msg = self.localizer.t_fmt(
                    "common.prefs.language.changed",
                    &[("language", lang_label.as_str())],
                );
                self.emit(webview, "toast", &json!({ "message": toast_msg }));
            }
            IncomingMessage::ReloadLocales => {
                let (new_localizer, i18n_payload) = load_runtime_i18n(&self.cfg.language);
                self.localizer = new_localizer;
                self.emit(webview, "i18n_updated", &json!({ "i18n": i18n_payload }));
                let toast_msg = self.localizer.t("common.prefs.language.reloaded");
                self.emit(webview, "toast", &json!({ "message": toast_msg }));
            }
            IncomingMessage::OpenLocalesFolder => {
                let dir = APP_META.locales_dir();
                let open_res =
                    ensure_safe_dir(&dir).and_then(|()| windows_assoc::open_folder(&dir));
                if let Err(err) = open_res {
                    self.emit_notice(
                        webview,
                        "warning",
                        self.localizer.t("common.dialog.notice_title"),
                        &err,
                    );
                }
            }
            IncomingMessage::ExportLocaleTemplate { mode } => {
                match build_export_locale_json(&mode, &self.cfg.language) {
                    Ok((suggested, json)) => {
                        let dir = APP_META.locales_dir();
                        let dialog_title_key = if mode == "current" {
                            "common.prefs.language.export_current"
                        } else {
                            "common.prefs.language.export_template"
                        };
                        let dialog_title = self.localizer.t(dialog_title_key).trim_end_matches('…');
                        let mut dialog = rfd::FileDialog::new()
                            .set_title(dialog_title)
                            .add_filter("JSON", &["json"])
                            .set_file_name(&suggested);
                        if ensure_safe_dir(&dir).is_ok() {
                            dialog = dialog.set_directory(&dir);
                        }
                        if let Some(target) = dialog.save_file() {
                            match write_exported_locale_atomic(&target, &json) {
                                Ok(()) => {
                                    let name = target
                                        .file_name()
                                        .and_then(|s| s.to_str())
                                        .map(strip_bidi_controls)
                                        .unwrap_or_else(|| strip_bidi_controls(&suggested));
                                    let msg = self.localizer.t_fmt(
                                        "caelcsv.toast.locale_exported",
                                        &[("name", name.as_str())],
                                    );
                                    self.emit(webview, "toast", &json!({ "message": msg }));
                                }
                                Err(err) => {
                                    let err_str = strip_bidi_controls(&err.to_string());
                                    let msg = self.localizer.t_fmt(
                                        "caelcsv.toast.locale_export_failed",
                                        &[("error", err_str.as_str())],
                                    );
                                    self.emit(webview, "toast", &json!({ "message": msg }));
                                }
                            }
                        }
                    }
                    Err(err) => {
                        let err_str = strip_bidi_controls(&err);
                        let msg = self.localizer.t_fmt(
                            "caelcsv.toast.locale_export_failed",
                            &[("error", err_str.as_str())],
                        );
                        self.emit(webview, "toast", &json!({ "message": msg }));
                    }
                }
            }
            IncomingMessage::RequestMemoryMetrics => {
                if self.cfg.show_memory_metrics {
                    let m = sample_memory_metrics();
                    self.emit(webview, "memory_metrics", &json!(m));
                }
            }
            IncomingMessage::RevealCurrentFile { doc_version } => {
                if doc_version == self.doc_version {
                    if let Some(path) = self.current_path.as_deref() {
                        match canonical_local_regular_file(path) {
                            Ok(clean_path) => {
                                let _ = windows_assoc::reveal_in_explorer(&clean_path);
                            }
                            Err(err) => {
                                self.emit_error(
                                    webview,
                                    self.localizer.t("caelcsv.dialog.cannot_reveal_title"),
                                    self.localizer.t("caelcsv.dialog.cannot_reveal_message"),
                                    Some(&format!("{err:?}")),
                                );
                            }
                        }
                    }
                }
            }
            IncomingMessage::ClearRecentFiles => {
                self.cfg.recent_files.clear();
                self.cfg_writer.schedule(|c| c.recent_files.clear());
                self.emit(webview, "recent_files", &json!({ "files": [] }));
                self.emit(
                    webview,
                    "toast",
                    &json!({ "message": self.localizer.t("caelcsv.toast.recent_cleared") }),
                );
            }
            IncomingMessage::CloseWindow => {
                let _ = proxy.send_event(UserEvent::CloseRequested);
            }
            IncomingMessage::DialogResponse { id, choice } => {
                if let Some(action) =
                    self.pending_dialogs
                        .take_matching(id, self.doc_version, 0, |k| {
                            matches!(k, PendingAction::UnsavedThen(DeferredAction::CloseWindow))
                        })
                {
                    match action {
                        PendingAction::OpenExternalUrl(url) => {
                            if choice == "open" {
                                if let Err(e) = windows_assoc::open_external_url(&url) {
                                    self.emit_error(
                                        webview,
                                        self.localizer.t("caelcsv.dialog.external_blocked_title"),
                                        &e,
                                        None,
                                    );
                                }
                            }
                        }
                        PendingAction::UnsavedThen(deferred) => match choice.as_str() {
                            "save" => {
                                if matches!(self.save_document(window, webview, false), Ok(true)) {
                                    self.execute_deferred_action(proxy, window, webview, deferred);
                                }
                            }
                            "discard" => {
                                self.execute_deferred_action(proxy, window, webview, deferred);
                            }
                            _ => {}
                        },
                    }
                }
            }
            IncomingMessage::EditCell {
                doc_version,
                query_id,
                view_row,
                col,
                value,
                move_dir,
            } => {
                if doc_version != self.doc_version || query_id != self.last_query_id {
                    return;
                }
                let Some(data_idx) = self.map_view_to_data_row(view_row) else {
                    return;
                };
                let Some(table_arc) = self.ensure_editable(webview) else {
                    return;
                };

                let formula_risk = is_formula_injection_risk(&value);
                let formula_toast = is_non_numeric_formula_risk(&value);
                let params = self.last_query_params.clone();
                let res = {
                    let mut t = table_arc.write().unwrap_or_else(|e| e.into_inner());
                    let was_match = t.row_matches_filter(data_idx, &params);
                    match t.set_cell(data_idx, col, value.clone()) {
                        Ok(changed) => {
                            let now_match = t.row_matches_filter(data_idx, &params);
                            Ok((
                                changed,
                                was_match,
                                now_match,
                                t.is_dirty(),
                                t.undo.can_undo(),
                                t.undo.can_redo(),
                                t.data_row_count(),
                                t.col_count,
                                t.file_size,
                            ))
                        }
                        Err(err) => Err(err),
                    }
                };

                match res {
                    Ok((
                        changed,
                        was_match,
                        now_match,
                        dirty,
                        can_undo,
                        can_redo,
                        data_row_count,
                        col_count,
                        file_size,
                    )) => {
                        let needs_requery = changed
                            && !params.is_identity()
                            && (params.sort_column == Some(col) || was_match != now_match);
                        if changed {
                            self.update_window_title(window);
                        }
                        if needs_requery {
                            if formula_toast {
                                self.emit(
                                    webview,
                                    "toast",
                                    &json!({
                                        "message": self.localizer.t("caelcsv.toast.formula_note_edit")
                                    }),
                                );
                            }
                            self.emit(
                                webview,
                                "edit_state",
                                &json!({
                                    "doc_version": self.doc_version,
                                    "dirty": dirty,
                                    "can_undo": can_undo,
                                    "can_redo": can_redo,
                                    "data_row_count": data_row_count,
                                    "col_count": col_count,
                                    "file_size": file_size,
                                }),
                            );
                            self.trigger_internal_requery(
                                proxy,
                                webview,
                                Some(PendingFocus {
                                    data_idx,
                                    col: Some(col),
                                    move_dir,
                                }),
                            );
                        } else {
                            self.emit(
                                webview,
                                "cell_edited",
                                &json!({
                                    "doc_version": self.doc_version,
                                    "query_id": self.last_query_id,
                                    "view_row": view_row,
                                    "col": col,
                                    "value": value,
                                    "changed": changed,
                                    "dirty": dirty,
                                    "can_undo": can_undo,
                                    "can_redo": can_redo,
                                    "formula_risk": formula_risk,
                                    "formula_toast": changed && formula_toast,
                                    "move_dir": move_dir,
                                    "data_row_count": data_row_count,
                                    "col_count": col_count,
                                    "file_size": file_size,
                                }),
                            );
                        }
                    }
                    Err(err) => {
                        self.emit_notice(
                            webview,
                            "warning",
                            self.localizer.t("caelcsv.dialog.edit_rejected_title"),
                            &err.to_string(),
                        );
                    }
                }
            }
            IncomingMessage::InsertRow {
                doc_version,
                query_id,
                view_row,
                position,
            } => {
                if doc_version != self.doc_version || query_id != self.last_query_id {
                    return;
                }
                let Some(table_arc) = self.ensure_editable(webview) else {
                    return;
                };
                let (insert_data_idx, insert_view_pos) = {
                    let t = table_arc.read().unwrap_or_else(|e| e.into_inner());
                    let cur_data_len = t.data_row_count();
                    let cur_view_len = self
                        .filtered_indices
                        .as_ref()
                        .map_or(cur_data_len, |v| v.len());
                    match view_row {
                        Some(vr) => {
                            let clamped_vr = vr.min(cur_view_len);
                            let base_data = self
                                .filtered_indices
                                .as_ref()
                                .and_then(|v| v.get(clamped_vr).map(|&i| i as usize))
                                .unwrap_or(clamped_vr.min(cur_data_len));
                            if position == "above" {
                                (base_data, clamped_vr)
                            } else {
                                (
                                    (base_data + 1).min(cur_data_len),
                                    (clamped_vr + 1).min(cur_view_len + 1),
                                )
                            }
                        }
                        None => {
                            if position == "above" {
                                (0, 0)
                            } else {
                                (cur_data_len, cur_view_len)
                            }
                        }
                    }
                };

                let result = {
                    let mut t = table_arc.write().unwrap_or_else(|e| e.into_inner());
                    t.insert_row(insert_data_idx).map(|idx| (idx, t.summary()))
                };
                match result {
                    Ok((actual_idx, summary)) => {
                        if let Some(indices_arc) = self.filtered_indices.as_ref() {
                            let mut next = Vec::with_capacity(indices_arc.len() + 1);
                            let ins_pos = insert_view_pos.min(indices_arc.len());
                            for (i, &existing) in indices_arc.iter().enumerate() {
                                if i == ins_pos {
                                    next.push(actual_idx as u32);
                                }
                                let shifted = if existing as usize >= actual_idx {
                                    existing + 1
                                } else {
                                    existing
                                };
                                next.push(shifted);
                            }
                            if ins_pos >= indices_arc.len() {
                                next.push(actual_idx as u32);
                            }
                            self.filtered_indices = Some(Arc::new(next));
                        }
                        self.emit_table_mutated(
                            window,
                            webview,
                            "insert_row",
                            &summary,
                            Some(insert_view_pos),
                            None,
                        );
                    }
                    Err(err) => {
                        self.emit_notice(
                            webview,
                            "warning",
                            self.localizer.t("caelcsv.dialog.cannot_insert_row_title"),
                            &err.to_string(),
                        );
                    }
                }
            }
            IncomingMessage::DeleteRow {
                doc_version,
                query_id,
                view_row,
            } => {
                if doc_version != self.doc_version || query_id != self.last_query_id {
                    return;
                }
                let Some(data_idx) = self.map_view_to_data_row(view_row) else {
                    return;
                };
                let Some(table_arc) = self.ensure_editable(webview) else {
                    return;
                };
                let result = {
                    let mut t = table_arc.write().unwrap_or_else(|e| e.into_inner());
                    t.delete_row(data_idx).map(|()| t.summary())
                };
                match result {
                    Ok(summary) => {
                        let next_focus = if let Some(indices_arc) = self.filtered_indices.as_ref() {
                            let mut next = Vec::with_capacity(indices_arc.len().saturating_sub(1));
                            for (i, &existing) in indices_arc.iter().enumerate() {
                                if i == view_row {
                                    continue;
                                }
                                let shifted = if existing as usize > data_idx {
                                    existing - 1
                                } else {
                                    existing
                                };
                                next.push(shifted);
                            }
                            let len = next.len();
                            self.filtered_indices = Some(Arc::new(next));
                            if len == 0 {
                                None
                            } else {
                                Some(view_row.min(len - 1))
                            }
                        } else if summary.data_row_count == 0 {
                            None
                        } else {
                            Some(view_row.min(summary.data_row_count - 1))
                        };
                        self.emit_table_mutated(
                            window,
                            webview,
                            "delete_row",
                            &summary,
                            next_focus,
                            None,
                        );
                    }
                    Err(err) => {
                        self.emit_notice(
                            webview,
                            "warning",
                            self.localizer.t("caelcsv.dialog.cannot_delete_row_title"),
                            &err.to_string(),
                        );
                    }
                }
            }
            IncomingMessage::InsertColumn {
                doc_version,
                col,
                position,
                name,
            } => {
                if doc_version != self.doc_version {
                    return;
                }
                let Some(table_arc) = self.ensure_editable(webview) else {
                    return;
                };
                let target_idx = if position == "left" {
                    col
                } else {
                    col.saturating_add(1)
                };
                let result = {
                    let mut t = table_arc.write().unwrap_or_else(|e| e.into_inner());
                    t.insert_column(target_idx, name)
                        .map(|idx| (idx, t.summary()))
                };
                match result {
                    Ok((actual_col, summary)) => {
                        self.apply_column_shift_to_query(ColumnShift::Inserted(actual_col));
                        self.emit_table_mutated(
                            window,
                            webview,
                            "insert_column",
                            &summary,
                            None,
                            Some(actual_col),
                        );
                    }
                    Err(err) => {
                        self.emit_notice(
                            webview,
                            "warning",
                            self.localizer.t("caelcsv.dialog.cannot_insert_col_title"),
                            &err.to_string(),
                        );
                    }
                }
            }
            IncomingMessage::DeleteColumn { doc_version, col } => {
                if doc_version != self.doc_version {
                    return;
                }
                let Some(table_arc) = self.ensure_editable(webview) else {
                    return;
                };
                let result = {
                    let mut t = table_arc.write().unwrap_or_else(|e| e.into_inner());
                    t.delete_column(col).map(|()| t.summary())
                };
                match result {
                    Ok(summary) => {
                        let old_filter = self.last_query_params.filter_column;
                        let old_sort = self.last_query_params.sort_column;
                        self.apply_column_shift_to_query(ColumnShift::Deleted(col));
                        let need_requery = old_filter == Some(col) || old_sort == Some(col);
                        let next_col = col.min(summary.col_count.saturating_sub(1));
                        self.emit_table_mutated(
                            window,
                            webview,
                            "delete_column",
                            &summary,
                            None,
                            Some(next_col),
                        );
                        if need_requery {
                            self.trigger_internal_requery(proxy, webview, None);
                        }
                    }
                    Err(err) => {
                        self.emit_notice(
                            webview,
                            "warning",
                            self.localizer.t("caelcsv.dialog.cannot_delete_col_title"),
                            &err.to_string(),
                        );
                    }
                }
            }
            IncomingMessage::RenameColumn {
                doc_version,
                col,
                name,
            } => {
                if doc_version != self.doc_version {
                    return;
                }
                let Some(table_arc) = self.ensure_editable(webview) else {
                    return;
                };
                let result = {
                    let mut t = table_arc.write().unwrap_or_else(|e| e.into_inner());
                    t.rename_column(col, name).map(|ch| (ch, t.summary()))
                };
                match result {
                    Ok((changed, summary)) => {
                        if changed {
                            self.emit_table_mutated(
                                window,
                                webview,
                                "rename_column",
                                &summary,
                                None,
                                Some(col),
                            );
                        }
                    }
                    Err(err) => {
                        self.emit_notice(
                            webview,
                            "warning",
                            self.localizer.t("caelcsv.dialog.cannot_rename_col_title"),
                            &err.to_string(),
                        );
                    }
                }
            }
            IncomingMessage::Undo { doc_version } => {
                if doc_version != self.doc_version {
                    return;
                }
                let Some(DocumentBacking::Editable(table_arc)) = self.current_doc.clone() else {
                    return;
                };
                let outcome_opt = {
                    let mut t = table_arc.write().unwrap_or_else(|e| e.into_inner());
                    t.undo().map(|o| (o, t.summary()))
                };
                if let Some((outcome, summary)) = outcome_opt {
                    if let Some(shift) = outcome.col_shift {
                        self.apply_column_shift_to_query(shift);
                    }
                    let need_requery = !self.last_query_params.is_identity()
                        && matches!(
                            outcome.kind,
                            UndoRedoKind::Cell
                                | UndoRedoKind::BatchCells
                                | UndoRedoKind::InsertRow
                                | UndoRedoKind::DeleteRow
                                | UndoRedoKind::DeleteColumn
                                | UndoRedoKind::ToggleHeader
                        );
                    self.emit_table_mutated(
                        window,
                        webview,
                        "undo",
                        &summary,
                        outcome.focus_row,
                        outcome.focus_col,
                    );
                    if need_requery {
                        let focus = outcome.focus_row.map(|r| PendingFocus {
                            data_idx: r,
                            col: outcome.focus_col,
                            move_dir: None,
                        });
                        self.trigger_internal_requery(proxy, webview, focus);
                    }
                }
            }
            IncomingMessage::Redo { doc_version } => {
                if doc_version != self.doc_version {
                    return;
                }
                let Some(DocumentBacking::Editable(table_arc)) = self.current_doc.clone() else {
                    return;
                };
                let outcome_opt = {
                    let mut t = table_arc.write().unwrap_or_else(|e| e.into_inner());
                    t.redo().map(|o| (o, t.summary()))
                };
                if let Some((outcome, summary)) = outcome_opt {
                    if let Some(shift) = outcome.col_shift {
                        self.apply_column_shift_to_query(shift);
                    }
                    let need_requery = !self.last_query_params.is_identity()
                        && matches!(
                            outcome.kind,
                            UndoRedoKind::Cell
                                | UndoRedoKind::BatchCells
                                | UndoRedoKind::InsertRow
                                | UndoRedoKind::DeleteRow
                                | UndoRedoKind::DeleteColumn
                                | UndoRedoKind::ToggleHeader
                        );
                    self.emit_table_mutated(
                        window,
                        webview,
                        "redo",
                        &summary,
                        outcome.focus_row,
                        outcome.focus_col,
                    );
                    if need_requery {
                        let focus = outcome.focus_row.map(|r| PendingFocus {
                            data_idx: r,
                            col: outcome.focus_col,
                            move_dir: None,
                        });
                        self.trigger_internal_requery(proxy, webview, focus);
                    }
                }
            }
            IncomingMessage::ResolveConflict {
                doc_version,
                resolution,
            } => {
                if doc_version != self.doc_version {
                    return;
                }
                match resolution.as_str() {
                    "reload" => {
                        if let Some(path) = self.current_path.clone() {
                            self.clear_conflict(webview);
                            self.start_load(
                                proxy,
                                webview,
                                window,
                                path,
                                self.delimiter_override,
                                self.has_header,
                            );
                        }
                    }
                    "keep" => {
                        if let Some(path) = self.current_path.clone() {
                            if let Ok(fp) = fingerprint_file(&path, MAX_EDITABLE_BYTES) {
                                self.last_saved_fp = Some(fp);
                            }
                        }
                        self.clear_conflict(webview);
                    }
                    "save_as" => {
                        let _ = self.save_document(window, webview, true);
                    }
                    _ => {}
                }
            }
            IncomingMessage::CopyRange {
                doc_version,
                query_id,
                r0,
                r1,
                c0,
                c1,
                safe,
                format,
            } => {
                if doc_version != self.doc_version || query_id != self.last_query_id {
                    return;
                }
                let Some(doc) = self.current_doc.as_ref() else {
                    return;
                };
                let total_view = self
                    .filtered_indices
                    .as_ref()
                    .map_or_else(|| doc.data_row_count(), |v| v.len());
                let col_count = match doc {
                    DocumentBacking::Indexed(d) => d.col_count,
                    DocumentBacking::Editable(t) => {
                        t.read().unwrap_or_else(|e| e.into_inner()).col_count
                    }
                };
                if total_view == 0 || col_count == 0 {
                    return;
                }
                let r_min = r0.min(r1).min(total_view - 1);
                let r_max = r0.max(r1).min(total_view - 1);
                let c_min = c0.min(c1).min(col_count - 1);
                let c_max = c0.max(c1).min(col_count - 1);
                let row_span = r_max - r_min + 1;
                let col_span = c_max - c_min + 1;
                if row_span.saturating_mul(col_span) > MAX_BATCH_CELLS {
                    let msg = self.localizer.t_fmt(
                        "caelcsv.dialog.copy_limit_message",
                        &[("max", &MAX_BATCH_CELLS.to_string())],
                    );
                    self.emit_notice(
                        webview,
                        "warning",
                        self.localizer.t("caelcsv.dialog.selection_too_large_title"),
                        &msg,
                    );
                    return;
                }
                let rows = match self.filtered_indices.as_ref() {
                    Some(indices) => doc.read_data_rows_by_indices(&indices[r_min..=r_max]),
                    None => doc.row_slice(r_min, row_span),
                };
                let as_csv = format.as_deref() == Some("csv");
                let mut lines = Vec::with_capacity(rows.len());
                for row in &rows {
                    let slice: Vec<&str> = (c_min..=c_max)
                        .map(|c| row.get(c).map(String::as_str).unwrap_or(""))
                        .collect();
                    let line = match (as_csv, safe) {
                        (true, true) => format_safe_csv_row(&slice),
                        (true, false) => format_delimited_row(&slice, b','),
                        (false, true) => format_safe_tsv_row(&slice),
                        (false, false) => format_delimited_row(&slice, b'\t'),
                    };
                    lines.push(line);
                }
                let text = lines.join("\n");
                let mode_label = match (as_csv, safe) {
                    (true, true) => self.localizer.t("caelcsv.toast.mode_csv_safe"),
                    (true, false) => self.localizer.t("caelcsv.toast.mode_csv_raw"),
                    (false, true) => self.localizer.t("caelcsv.toast.mode_tsv_safe"),
                    (false, false) => self.localizer.t("caelcsv.toast.mode_tsv_raw"),
                };
                let toast_msg = self.localizer.t_fmt(
                    "caelcsv.toast.copied_range",
                    &[
                        ("rows", &row_span.to_string()),
                        ("cols", &col_span.to_string()),
                        ("mode", mode_label),
                    ],
                );
                self.emit(
                    webview,
                    "clipboard_write",
                    &json!({
                        "text": text,
                        "toast": toast_msg,
                    }),
                );
            }
            IncomingMessage::ClearRange {
                doc_version,
                query_id,
                r0,
                r1,
                c0,
                c1,
            } => {
                if doc_version != self.doc_version || query_id != self.last_query_id {
                    return;
                }
                let Some(table_arc) = self.ensure_editable(webview) else {
                    return;
                };
                let (total_view, col_count) = {
                    let t = table_arc.read().unwrap_or_else(|e| e.into_inner());
                    let tv = self
                        .filtered_indices
                        .as_ref()
                        .map_or_else(|| t.data_row_count(), |v| v.len());
                    (tv, t.col_count)
                };
                if total_view == 0 || col_count == 0 {
                    return;
                }
                let r_min = r0.min(r1).min(total_view - 1);
                let r_max = r0.max(r1).min(total_view - 1);
                let c_min = c0.min(c1).min(col_count - 1);
                let c_max = c0.max(c1).min(col_count - 1);
                let cell_count = (r_max - r_min + 1).saturating_mul(c_max - c_min + 1);
                if cell_count > MAX_BATCH_CELLS {
                    let msg = self.localizer.t_fmt(
                        "caelcsv.dialog.clear_limit_message",
                        &[("max", &MAX_BATCH_CELLS.to_string())],
                    );
                    self.emit_notice(
                        webview,
                        "warning",
                        self.localizer.t("caelcsv.dialog.selection_too_large_title"),
                        &msg,
                    );
                    return;
                }
                let mut edits = Vec::with_capacity(cell_count);
                for vr in r_min..=r_max {
                    if let Some(data_idx) = self.map_view_to_data_row(vr) {
                        for c in c_min..=c_max {
                            edits.push((data_idx, c, String::new()));
                        }
                    }
                }
                let result = {
                    let mut t = table_arc.write().unwrap_or_else(|e| e.into_inner());
                    t.apply_cell_batch(edits, 0, 0).map(|s| (s, t.summary()))
                };
                match result {
                    Ok((stats, summary)) => {
                        if stats.changed_cells > 0 {
                            self.emit_table_mutated(
                                window,
                                webview,
                                "clear_range",
                                &summary,
                                Some(r_min),
                                Some(c_min),
                            );
                            let cells_str = self.localizer.t_plural(
                                "caelcsv.count.cells",
                                stats.changed_cells as u64,
                                &[],
                            );
                            let msg = self.localizer.t_fmt(
                                "caelcsv.toast.cleared_cells",
                                &[("cells", cells_str.as_str())],
                            );
                            self.emit(webview, "toast", &json!({ "message": msg }));
                            if !self.last_query_params.is_identity() {
                                self.trigger_internal_requery(proxy, webview, None);
                            }
                        }
                    }
                    Err(err) => {
                        self.emit_notice(
                            webview,
                            "warning",
                            self.localizer.t("caelcsv.dialog.cannot_clear_range_title"),
                            &err.to_string(),
                        );
                    }
                }
            }
            IncomingMessage::PasteGrid {
                doc_version,
                query_id,
                start_view_row,
                start_col,
                raw_text,
                expand_grid,
            } => {
                if doc_version != self.doc_version || query_id != self.last_query_id {
                    return;
                }
                let Some(table_arc) = self.ensure_editable(webview) else {
                    return;
                };
                let fallback_delim = {
                    let t = table_arc.read().unwrap_or_else(|e| e.into_inner());
                    t.delimiter
                };
                let grid = parse_clipboard_grid(&raw_text, fallback_delim);
                if grid.is_empty() {
                    return;
                }
                let total_cells: usize = grid.iter().map(Vec::len).sum();
                if total_cells > MAX_BATCH_CELLS {
                    let msg = self.localizer.t_fmt(
                        "caelcsv.dialog.paste_limit_message",
                        &[("max", &MAX_BATCH_CELLS.to_string())],
                    );
                    self.emit_notice(
                        webview,
                        "warning",
                        self.localizer.t("caelcsv.dialog.paste_too_large_title"),
                        &msg,
                    );
                    return;
                }
                let max_paste_cols = grid.iter().map(Vec::len).max().unwrap_or(0);
                if max_paste_cols == 0 {
                    return;
                }

                let (orig_data_rows, orig_cols, orig_view_len) = {
                    let t = table_arc.read().unwrap_or_else(|e| e.into_inner());
                    let tv = self
                        .filtered_indices
                        .as_ref()
                        .map_or_else(|| t.data_row_count(), |v| v.len());
                    (t.data_row_count(), t.col_count, tv)
                };

                let extra_cols = if expand_grid {
                    start_col
                        .saturating_add(max_paste_cols)
                        .saturating_sub(orig_cols)
                } else {
                    0
                };
                let extra_rows = if expand_grid {
                    start_view_row
                        .saturating_add(grid.len())
                        .saturating_sub(orig_view_len)
                } else {
                    0
                };
                let target_cols = orig_cols.saturating_add(extra_cols);

                let mut edits = Vec::with_capacity(total_cells);
                let mut overflow_idx = 0usize;
                let mut touched_existing_row = false;
                for (dr, pasted_row) in grid.into_iter().enumerate() {
                    let vr = start_view_row.saturating_add(dr);
                    let data_idx = if vr < orig_view_len {
                        let Some(idx) = self.map_view_to_data_row(vr) else {
                            continue;
                        };
                        touched_existing_row = true;
                        idx
                    } else if expand_grid {
                        let idx = orig_data_rows + overflow_idx;
                        overflow_idx += 1;
                        idx
                    } else {
                        break;
                    };
                    for (dc, val) in pasted_row.into_iter().enumerate() {
                        let col = start_col.saturating_add(dc);
                        if col >= target_cols {
                            break;
                        }
                        edits.push((data_idx, col, val));
                    }
                }

                let result = {
                    let mut t = table_arc.write().unwrap_or_else(|e| e.into_inner());
                    t.apply_cell_batch(edits, extra_rows, extra_cols)
                        .map(|s| (s, t.summary()))
                };
                match result {
                    Ok((stats, summary)) => {
                        if stats.added_rows > 0 {
                            if let Some(indices_arc) = self.filtered_indices.as_ref() {
                                let mut next =
                                    Vec::with_capacity(indices_arc.len() + stats.added_rows);
                                next.extend_from_slice(indices_arc);
                                for offset in 0..stats.added_rows {
                                    next.push((orig_data_rows + offset) as u32);
                                }
                                self.filtered_indices = Some(Arc::new(next));
                            }
                        }
                        if stats.changed_cells > 0 || stats.added_rows > 0 || stats.added_cols > 0 {
                            self.emit_table_mutated(
                                window,
                                webview,
                                "paste_grid",
                                &summary,
                                Some(start_view_row),
                                Some(start_col),
                            );
                            let cells_str = self.localizer.t_plural(
                                "caelcsv.count.cells",
                                stats.changed_cells as u64,
                                &[],
                            );
                            let msg = if stats.non_numeric_formula_cells > 0 {
                                let count_str = stats.non_numeric_formula_cells.to_string();
                                self.localizer.t_fmt(
                                    "caelcsv.toast.pasted_cells_formula",
                                    &[("cells", cells_str.as_str()), ("count", count_str.as_str())],
                                )
                            } else {
                                self.localizer.t_fmt(
                                    "caelcsv.toast.pasted_cells",
                                    &[("cells", cells_str.as_str())],
                                )
                            };
                            self.emit(webview, "toast", &json!({ "message": msg }));
                            if touched_existing_row && !self.last_query_params.is_identity() {
                                self.trigger_internal_requery(proxy, webview, None);
                            }
                        }
                    }
                    Err(err) => {
                        self.emit_notice(
                            webview,
                            "warning",
                            self.localizer.t("caelcsv.dialog.paste_rejected_title"),
                            &err.to_string(),
                        );
                    }
                }
            }
            IncomingMessage::FindMatch {
                doc_version,
                query_id,
                needle,
                column,
                case_sensitive,
                whole_cell,
                from_view_row,
                from_col,
                backwards,
            } => {
                if doc_version != self.doc_version || query_id != self.last_query_id {
                    return;
                }
                let from = from_view_row.map(|r| (r, from_col.unwrap_or(0)));
                let hit = self.find_next_match(
                    &needle,
                    column,
                    case_sensitive,
                    whole_cell,
                    from,
                    backwards,
                );
                self.emit_find_match(webview, doc_version, query_id, hit);
            }
            IncomingMessage::ReplaceCurrent {
                doc_version,
                query_id,
                view_row,
                col,
                needle,
                replacement,
                column,
                case_sensitive,
                whole_cell,
            } => {
                if doc_version != self.doc_version || query_id != self.last_query_id {
                    return;
                }
                if needle.is_empty() {
                    return;
                }
                let Some(table_arc) = self.ensure_editable(webview) else {
                    return;
                };
                let can_check_here = column.is_none_or(|c| c == col);
                if can_check_here {
                    if let Some(data_idx) = self.map_view_to_data_row(view_row) {
                        let params = self.last_query_params.clone();
                        let updated_opt = {
                            let t = table_arc.read().unwrap_or_else(|e| e.into_inner());
                            t.rows
                                .get(data_idx)
                                .and_then(|r| r.get(col))
                                .map(String::as_str)
                                .and_then(|cur| {
                                    replace_in_cell(
                                        cur,
                                        &needle,
                                        &replacement,
                                        case_sensitive,
                                        whole_cell,
                                    )
                                })
                        };
                        if let Some(new_val) = updated_opt {
                            let formula_risk = is_formula_injection_risk(&new_val);
                            let formula_toast = is_non_numeric_formula_risk(&new_val);
                            let res = {
                                let mut t = table_arc.write().unwrap_or_else(|e| e.into_inner());
                                let was_match = t.row_matches_filter(data_idx, &params);
                                t.set_cell(data_idx, col, new_val.clone()).map(|ch| {
                                    let now_match = t.row_matches_filter(data_idx, &params);
                                    (
                                        ch,
                                        was_match,
                                        now_match,
                                        t.is_dirty(),
                                        t.undo.can_undo(),
                                        t.undo.can_redo(),
                                        t.data_row_count(),
                                        t.col_count,
                                        t.file_size,
                                    )
                                })
                            };
                            match res {
                                Ok((
                                    changed,
                                    was_match,
                                    now_match,
                                    dirty,
                                    can_undo,
                                    can_redo,
                                    data_row_count,
                                    col_count,
                                    file_size,
                                )) => {
                                    if changed {
                                        self.update_window_title(window);
                                    }
                                    let needs_requery = changed
                                        && !params.is_identity()
                                        && (params.sort_column == Some(col)
                                            || was_match != now_match);
                                    if needs_requery {
                                        self.emit(
                                            webview,
                                            "edit_state",
                                            &json!({
                                                "doc_version": self.doc_version,
                                                "dirty": dirty,
                                                "can_undo": can_undo,
                                                "can_redo": can_redo,
                                                "data_row_count": data_row_count,
                                                "col_count": col_count,
                                                "file_size": file_size,
                                            }),
                                        );
                                        if formula_toast {
                                            self.emit(
                                                webview,
                                                "toast",
                                                &json!({
                                                    "message": self.localizer.t("caelcsv.toast.formula_note_replace")
                                                }),
                                            );
                                        }
                                        self.trigger_internal_requery(
                                            proxy,
                                            webview,
                                            Some(PendingFocus {
                                                data_idx,
                                                col: Some(col),
                                                move_dir: None,
                                            }),
                                        );
                                        return;
                                    }
                                    self.emit(
                                        webview,
                                        "cell_edited",
                                        &json!({
                                            "doc_version": self.doc_version,
                                            "query_id": self.last_query_id,
                                            "view_row": view_row,
                                            "col": col,
                                            "value": new_val,
                                            "changed": changed,
                                            "dirty": dirty,
                                            "can_undo": can_undo,
                                            "can_redo": can_redo,
                                            "formula_risk": formula_risk,
                                            "formula_toast": changed && formula_toast,
                                            "move_dir": "none",
                                            "data_row_count": data_row_count,
                                            "col_count": col_count,
                                            "file_size": file_size,
                                        }),
                                    );
                                }
                                Err(err) => {
                                    self.emit_notice(
                                        webview,
                                        "warning",
                                        self.localizer.t("caelcsv.dialog.replace_rejected_title"),
                                        &err.to_string(),
                                    );
                                    return;
                                }
                            }
                        }
                    }
                }
                let hit = self.find_next_match(
                    &needle,
                    column,
                    case_sensitive,
                    whole_cell,
                    Some((view_row, col)),
                    false,
                );
                self.emit_find_match(webview, doc_version, query_id, hit);
            }
            IncomingMessage::ReplaceAll {
                doc_version,
                query_id,
                needle,
                replacement,
                column,
                case_sensitive,
                whole_cell,
            } => {
                if doc_version != self.doc_version || query_id != self.last_query_id {
                    return;
                }
                if needle.is_empty() {
                    return;
                }
                let Some(table_arc) = self.ensure_editable(webview) else {
                    return;
                };
                let data_indices: Vec<usize> = match self.filtered_indices.as_ref() {
                    Some(indices) => indices.iter().map(|&i| i as usize).collect(),
                    None => {
                        let count = table_arc
                            .read()
                            .unwrap_or_else(|e| e.into_inner())
                            .data_row_count();
                        (0..count).collect()
                    }
                };
                let result = {
                    let mut t = table_arc.write().unwrap_or_else(|e| e.into_inner());
                    t.replace_in_rows(
                        &data_indices,
                        column,
                        &needle,
                        &replacement,
                        case_sensitive,
                        whole_cell,
                    )
                    .map(|s| (s, t.summary()))
                };
                match result {
                    Ok((stats, summary)) => {
                        if stats.changed_cells > 0 {
                            self.emit_table_mutated(
                                window,
                                webview,
                                "replace_all",
                                &summary,
                                None,
                                None,
                            );
                            let cells_str = self.localizer.t_plural(
                                "caelcsv.count.cells",
                                stats.changed_cells as u64,
                                &[],
                            );
                            let msg = if stats.non_numeric_formula_cells > 0 {
                                let count_str = stats.non_numeric_formula_cells.to_string();
                                self.localizer.t_fmt(
                                    "caelcsv.toast.replaced_cells_formula",
                                    &[("cells", cells_str.as_str()), ("count", count_str.as_str())],
                                )
                            } else {
                                self.localizer.t_fmt(
                                    "caelcsv.toast.replaced_cells",
                                    &[("cells", cells_str.as_str())],
                                )
                            };
                            self.emit(webview, "toast", &json!({ "message": msg }));
                            if !self.last_query_params.is_identity() {
                                self.trigger_internal_requery(proxy, webview, None);
                            }
                        } else {
                            self.emit(
                                webview,
                                "toast",
                                &json!({
                                    "message": self.localizer.t("caelcsv.toast.no_matching_cells")
                                }),
                            );
                        }
                    }
                    Err(err) => {
                        self.emit_notice(
                            webview,
                            "warning",
                            self.localizer
                                .t("caelcsv.dialog.replace_all_rejected_title"),
                            &err.to_string(),
                        );
                    }
                }
            }
            IncomingMessage::ToggleFullscreen => {
                if window.fullscreen().is_some() {
                    window.set_fullscreen(None);
                } else {
                    window.set_fullscreen(Some(Fullscreen::Borderless(None)));
                }
            }
        }
    }
}

fn serve_protocol_asset(
    req_path: &str,
    cfg: &CaelCsvConfig,
    user_fonts: &UserFontStore,
    initial_error: Option<&str>,
) -> Response<std::borrow::Cow<'static, [u8]>> {
    let clean = normalize_asset_path(req_path);
    if let Some(asset) = resolve_cael_asset(clean, Some(user_fonts)) {
        return build_asset_response(200, asset.mime, asset.bytes);
    }
    match clean {
        "/" | "/index.html" => {
            let system_dark = windows_assoc::is_system_dark_mode();
            let theme_catalog = themes::load_themes(&APP_META);
            let (localizer, i18n_payload) = load_runtime_i18n(&cfg.language);
            let user_fonts_snap = user_fonts.snapshot();
            let html = build_index_html(&HtmlShellParams {
                cfg,
                system_dark,
                version: APP_VERSION,
                themes: &theme_catalog.themes,
                theme_warnings: &theme_catalog.warnings,
                is_registered: windows_assoc::is_registered(&APP_META),
                initial_error,
                localizer: &localizer,
                i18n: &i18n_payload,
                user_fonts: &user_fonts_snap,
            });
            Response::builder()
                .status(StatusCode::OK)
                .header(CONTENT_TYPE, "text/html; charset=utf-8")
                .header("X-Content-Type-Options", "nosniff")
                .header("Cache-Control", "no-store")
                .body(std::borrow::Cow::Owned(html.into_bytes()))
                .unwrap()
        }
        "/app.css" => Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, "text/css; charset=utf-8")
            .header("X-Content-Type-Options", "nosniff")
            .header("Cache-Control", "no-store")
            .body(std::borrow::Cow::Borrowed(APP_CSS.as_bytes()))
            .unwrap(),
        "/app.js" => Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, "application/javascript; charset=utf-8")
            .header("X-Content-Type-Options", "nosniff")
            .header("Cache-Control", "no-store")
            .body(std::borrow::Cow::Borrowed(APP_JS.as_bytes()))
            .unwrap(),
        "/icon-128.png" => Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, "image/png")
            .header("X-Content-Type-Options", "nosniff")
            .header("Cache-Control", "no-store")
            .body(std::borrow::Cow::Borrowed(ICON_128_PNG))
            .unwrap(),
        _ => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .header(CONTENT_TYPE, "text/plain; charset=utf-8")
            .header("X-Content-Type-Options", "nosniff")
            .header("Cache-Control", "no-store")
            .body(std::borrow::Cow::Borrowed(b"Not Found".as_slice()))
            .unwrap(),
    }
}

fn flush_window_and_config(window: &Window, cfg_writer: &mut DebouncedConfigWriter<CaelCsvConfig>) {
    let scale = window.scale_factor();
    let size: LogicalSize<f64> = window.inner_size().to_logical(scale);
    let maximized = window.is_maximized();
    let pos = if maximized {
        None
    } else {
        window.outer_position().ok()
    };
    let mut geom = WindowGeometry {
        width: Some(size.width.round() as u32),
        height: Some(size.height.round() as u32),
        x: pos.map(|p| p.x),
        y: pos.map(|p| p.y),
        maximized,
    };
    geom.clamp();
    cfg_writer.schedule(move |c| {
        c.window = geom;
    });
    cfg_writer.flush();
}

fn main() {
    let args = match parse_cli() {
        CliOutcome::Exit(code) => std::process::exit(code),
        CliOutcome::Run(a) => a,
    };

    // 1. Load config first.
    let cfg_path = APP_META.config_toml_path();
    let cfg: CaelCsvConfig = load_from(&cfg_path);

    // 2. Configure Linux WebKitGTK env BEFORE spawning any threads or EventLoop.
    init_linux_webkit_env_pre_threads(cfg.gpu_acceleration);

    // 3. Single-instance IPC (unless --new-window).
    let pipe_name = single_instance::default_pipe_name(&APP_META);
    if !args.new_window
        && single_instance::try_forward_to_existing(&pipe_name, args.file_path.as_deref())
    {
        return;
    }

    // 4. Clean orphaned ephemeral WebView2 profiles from crashed processes.
    cleanup_stale_ephemeral_profiles(&APP_META);

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    if !args.new_window {
        let tx = proxy.clone();
        single_instance::start_listener(&APP_META, pipe_name, move |path_opt| {
            let _ = tx.send_event(UserEvent::ExternalOpen(path_opt));
        });
    }

    // 5. Build zero-flash hidden window.
    let window = build_zero_flash_window(
        &event_loop,
        &ZeroFlashWindowOptions {
            title: APP_META.display_name,
            default_size: (1180, 760),
            geometry: &cfg.window,
            always_on_top: cfg.always_on_top,
            icon_rgba64: Some(ICON_64_RGBA),
        },
    )
    .expect("Failed to create window");

    // 6. Apply DWM / theme appearance and retrieve initial background RGB.
    let system_dark = windows_assoc::is_system_dark_mode();
    let bg_rgb = apply_window_appearance(
        window_hwnd(&window),
        &APP_META,
        cfg.theme_mode,
        &cfg.color_theme,
        system_dark,
        cfg.match_titlebar_color,
        cfg.mica_backdrop,
    );

    // 7. Prepare WebContext + ephemeral profile guard.
    let launch_opts = WebViewLaunchOptions {
        ephemeral: true,
        gpu_acceleration: cfg.gpu_acceleration,
        devtools: cfg!(debug_assertions),
    };
    let (mut web_context, mut ephemeral_guard) = prepare_web_context(&APP_META, &launch_opts);
    let app_origin = custom_protocol_origin(APP_META.slug);
    let initial_cfg = cfg.clone();
    let (localizer, _initial_i18n_payload) = load_runtime_i18n(&cfg.language);
    let shared_language = Arc::new(Mutex::new(cfg.language.clone()));
    let proto_language = Arc::clone(&shared_language);
    let user_fonts = Arc::new(UserFontStore::new());
    user_fonts.reload(&APP_META.fonts_dir(), &AppMeta::shared_fonts_dir());
    let proto_user_fonts = Arc::clone(&user_fonts);

    let ipc_proxy = proxy.clone();
    let ipc_origin = app_origin.clone();
    let nav_origin = app_origin.clone();

    #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
    let mut builder = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_url(format!("{app_origin}/"))
        .with_background_color((bg_rgb.0, bg_rgb.1, bg_rgb.2, 255))
        .with_devtools(launch_opts.devtools)
        .with_incognito(launch_opts.ephemeral)
        .with_custom_protocol(APP_META.slug.to_string(), move |_id, request| {
            let current_lang = proto_language
                .lock()
                .map(|g| g.clone())
                .unwrap_or_else(|_| initial_cfg.language.clone());
            let mut cfg_snapshot = initial_cfg.clone();
            cfg_snapshot.language = current_lang;
            serve_protocol_asset(request.uri().path(), &cfg_snapshot, &proto_user_fonts, None)
        })
        .with_ipc_handler(move |req| {
            let uri_str = req.uri().to_string();
            let body = req.body();
            if is_same_app_origin(&uri_str, &ipc_origin) && body.len() <= MAX_IPC_MESSAGE_BYTES {
                let _ = ipc_proxy.send_event(UserEvent::Ipc(body.clone()));
            }
        })
        .with_navigation_handler(move |url| is_same_app_origin(&url, &nav_origin))
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        .with_drag_drop_handler(|_| false);

    #[cfg(target_os = "windows")]
    {
        builder = builder
            .with_additional_browser_args(build_webview2_browser_args(launch_opts.gpu_acceleration))
            .with_browser_accelerator_keys(false)
            .with_default_context_menus(false);
    }

    let webview = builder.build(&window).expect("Failed to create WebView");

    #[cfg(target_os = "windows")]
    cael_shell::webview::tune_webview2_runtime(&webview);

    let watch_proxy = proxy.clone();
    let watcher = FileWatcher::new(move |changed_path| {
        let _ = watch_proxy.send_event(UserEvent::FileChangedOnDisk(changed_path));
    })
    .ok();

    let mut state = AppState {
        cfg,
        cfg_writer: DebouncedConfigWriter::new(cfg_path),
        localizer,
        shared_language,
        user_fonts,
        doc_version: 0,
        active_load_id: Arc::new(AtomicU64::new(0)),
        active_query_id: Arc::new(AtomicU64::new(0)),
        active_profile_id: Arc::new(AtomicU64::new(0)),
        current_doc: None,
        current_path: None,
        current_display_name: String::new(),
        delimiter_override: None,
        has_header: true,
        filtered_indices: None,
        last_query_id: 0,
        last_query_params: QueryParams::default(),
        pending_focus_target: None,
        pending_cli_path: args.file_path,
        pending_dialogs: PendingDialogGuard::new(),
        watcher,
        last_saved_fp: None,
        external_conflict: false,
        external_missing: false,
        ui_ready: false,
    };
    state.has_header = state.cfg.has_header_default;

    // Show window only after WebView is built with matching background color.
    window.set_visible(true);

    let mut webview_opt = Some(webview);
    let mut web_context_opt = Some(web_context);

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::NewEvents(StartCause::Init) => {}
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if state.is_dirty() {
                    if let Some(wv) = webview_opt.as_ref() {
                        state.guard_dirty_then(&proxy, &window, wv, DeferredAction::CloseWindow);
                    }
                    return;
                }
                flush_window_and_config(&window, &mut state.cfg_writer);
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(user_event) => {
                let Some(wv) = webview_opt.as_ref() else {
                    return;
                };
                match user_event {
                    UserEvent::Ipc(raw) => {
                        state.handle_ipc(&raw, &proxy, &window, wv);
                    }
                    UserEvent::ExternalOpen(path_opt) => {
                        window.set_minimized(false);
                        window.set_focus();
                        if let Some(p) = path_opt {
                            if state.ui_ready {
                                state.guard_dirty_then(
                                    &proxy,
                                    &window,
                                    wv,
                                    DeferredAction::ExternalOpen(p),
                                );
                            } else {
                                state.pending_cli_path = Some(p);
                            }
                        }
                    }
                    UserEvent::LoadFinished {
                        doc_version,
                        result,
                    } => {
                        if doc_version != state.doc_version {
                            return;
                        }
                        match result {
                            Ok(doc) => {
                                let summary = doc.summary();
                                let doc_path = doc.path.clone();
                                state.last_saved_fp = doc.initial_fingerprint;
                                state.current_display_name = summary.display_name.clone();
                                state.current_doc = Some(DocumentBacking::Indexed(doc));
                                state.filtered_indices = None;
                                state.last_query_id = 0;
                                state.last_query_params = QueryParams::default();
                                state.pending_focus_target = None;
                                if let Some(w) = state.watcher.as_mut() {
                                    let _ = w.watch(&doc_path);
                                }
                                state.update_window_title(&window);
                                state.record_recent(wv, &doc_path);
                                state.emit(
                                    wv,
                                    "doc_loaded",
                                    &json!({
                                        "doc_version": doc_version,
                                        "query_id": 0,
                                        "delimiter_override": delimiter_override_str(state.delimiter_override),
                                        "summary": summary,
                                    }),
                                );
                                if state.cfg.show_memory_metrics {
                                    let m = sample_memory_metrics();
                                    state.emit(wv, "memory_metrics", &json!(m));
                                }
                            }
                            Err(CsvError::Cancelled) => {}
                            Err(err) => {
                                state.emit(wv, "busy", &json!({ "busy": false }));
                                state.emit_error(
                                    wv,
                                    state.localizer.t("caelcsv.dialog.failed_open_title"),
                                    &err.to_string(),
                                    None,
                                );
                            }
                        }
                    }
                    UserEvent::QueryFinished {
                        doc_version,
                        query_id,
                        result,
                    } => {
                        if doc_version != state.doc_version || query_id != state.last_query_id {
                            return;
                        }
                        let Some(doc) = state.current_doc.as_ref() else {
                            return;
                        };
                        match result {
                            Ok(opt_indices) => {
                                let total_count = doc.data_row_count();
                                let filtered_count = opt_indices
                                    .as_ref()
                                    .map(Vec::len)
                                    .unwrap_or(total_count);
                                let focus = state.pending_focus_target.take();
                                let (preserve_scroll, focus_view_row, focus_col, move_dir, hidden) =
                                    match focus {
                                        Some(pf) => match opt_indices.as_deref() {
                                            Some(idxs) => {
                                                match idxs
                                                    .iter()
                                                    .position(|&i| i as usize == pf.data_idx)
                                                {
                                                    Some(pos) => (
                                                        true,
                                                        Some(pos),
                                                        pf.col,
                                                        pf.move_dir,
                                                        false,
                                                    ),
                                                    None => (true, None, pf.col, None, true),
                                                }
                                            }
                                            None => (
                                                true,
                                                Some(pf.data_idx),
                                                pf.col,
                                                pf.move_dir,
                                                false,
                                            ),
                                        },
                                        None => (false, None, None, None, false),
                                    };
                                state.filtered_indices = opt_indices.map(Arc::new);
                                state.emit(
                                    wv,
                                    "query_ready",
                                    &json!({
                                        "doc_version": doc_version,
                                        "query_id": query_id,
                                        "filtered_count": filtered_count,
                                        "total_count": total_count,
                                        "preserve_scroll": preserve_scroll,
                                        "focus_view_row": focus_view_row,
                                        "focus_col": focus_col,
                                        "move_dir": move_dir,
                                        "row_hidden_by_filter": hidden,
                                        "filter_column": state.last_query_params.filter_column,
                                        "sort_column": state.last_query_params.sort_column,
                                        "sort_desc": state.last_query_params.sort_desc,
                                    }),
                                );
                            }
                            Err(CsvError::Cancelled) => {}
                            Err(err) => {
                                state.pending_focus_target = None;
                                state.emit(wv, "busy", &json!({ "busy": false }));
                                state.emit_error(
                                    wv,
                                    state.localizer.t("caelcsv.dialog.query_error_title"),
                                    &err.to_string(),
                                    None,
                                );
                            }
                        }
                    }
                    UserEvent::FileChangedOnDisk(changed_path) => {
                        if state.is_untitled() {
                            return;
                        }
                        let Some(cur_path) = state.current_path.clone() else {
                            return;
                        };
                        if !cael_core::util::paths_equal(&cur_path, &changed_path) {
                            return;
                        }
                        let doc_version = state.doc_version;
                        let tx = proxy.clone();
                        let _ = std::thread::Builder::new()
                            .name("caelcsv-disk-check".to_string())
                            .spawn(move || {
                                let outcome = match std::fs::symlink_metadata(&cur_path) {
                                    Ok(meta) => {
                                        if meta.len() > MAX_EDITABLE_BYTES {
                                            DiskCheckOutcome::LargeFileChanged
                                        } else {
                                            match fingerprint_file(&cur_path, MAX_EDITABLE_BYTES) {
                                                Ok(fp) => DiskCheckOutcome::Fingerprint(fp),
                                                Err(_) => DiskCheckOutcome::Error,
                                            }
                                        }
                                    }
                                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                                        DiskCheckOutcome::Missing
                                    }
                                    Err(_) => DiskCheckOutcome::Error,
                                };
                                let _ = tx.send_event(UserEvent::DiskCheckFinished {
                                    doc_version,
                                    path: cur_path,
                                    outcome,
                                });
                            });
                    }
                    UserEvent::DiskCheckFinished {
                        doc_version,
                        path,
                        outcome,
                    } => {
                        if doc_version != state.doc_version || state.is_untitled() {
                            return;
                        }
                        let Some(cur_path) = state.current_path.as_deref() else {
                            return;
                        };
                        if !cael_core::util::paths_equal(cur_path, &path) {
                            return;
                        }
                        match outcome {
                            DiskCheckOutcome::Error => {}
                            DiskCheckOutcome::Fingerprint(fp)
                                if is_self_save(state.last_saved_fp, fp) => {}
                            DiskCheckOutcome::Missing => {
                                state.external_conflict = true;
                                state.external_missing = true;
                                state.emit(
                                    wv,
                                    "external_conflict",
                                    &json!({
                                        "conflict": true,
                                        "missing": true,
                                        "read_only_reload": false,
                                    }),
                                );
                            }
                            DiskCheckOutcome::LargeFileChanged => {
                                if state.is_dirty() {
                                    state.external_conflict = true;
                                    state.external_missing = false;
                                    state.emit(
                                        wv,
                                        "external_conflict",
                                        &json!({
                                            "conflict": true,
                                            "missing": false,
                                            "read_only_reload": false,
                                        }),
                                    );
                                } else {
                                    state.external_conflict = true;
                                    state.external_missing = false;
                                    state.emit(
                                        wv,
                                        "external_conflict",
                                        &json!({
                                            "conflict": true,
                                            "missing": false,
                                            "read_only_reload": true,
                                        }),
                                    );
                                }
                            }
                            DiskCheckOutcome::Fingerprint(_) => {
                                if state.is_dirty() {
                                    state.external_conflict = true;
                                    state.external_missing = false;
                                    state.emit(
                                        wv,
                                        "external_conflict",
                                        &json!({
                                            "conflict": true,
                                            "missing": false,
                                            "read_only_reload": false,
                                        }),
                                    );
                                } else if state.is_editable() {
                                    state.start_load(
                                        &proxy,
                                        wv,
                                        &window,
                                        path,
                                        state.delimiter_override,
                                        state.has_header,
                                    );
                                    state.emit(
                                        wv,
                                        "toast",
                                        &json!({
                                            "message": state.localizer.t("caelcsv.toast.reloaded_from_disk")
                                        }),
                                    );
                                } else {
                                    state.external_conflict = true;
                                    state.external_missing = false;
                                    state.emit(
                                        wv,
                                        "external_conflict",
                                        &json!({
                                            "conflict": true,
                                            "missing": false,
                                            "read_only_reload": true,
                                        }),
                                    );
                                }
                            }
                        }
                    }
                    UserEvent::ProfileFinished {
                        doc_version,
                        profile_id,
                        result,
                    } => {
                        if doc_version != state.doc_version
                            || profile_id != state.active_profile_id.load(Ordering::Relaxed)
                        {
                            return;
                        }
                        match result {
                            Ok(profile) => {
                                state.emit(
                                    wv,
                                    "profile_ready",
                                    &json!({
                                        "doc_version": doc_version,
                                        "profile_id": profile_id,
                                        "profile": profile,
                                    }),
                                );
                            }
                            Err(CsvError::Cancelled) => {}
                            Err(err) => {
                                state.emit_error(
                                    wv,
                                    state.localizer.t("caelcsv.dialog.profile_error_title"),
                                    &err.to_string(),
                                    None,
                                );
                            }
                        }
                    }
                    UserEvent::UpdateFinished(res) => {
                        state.emit(wv, "update_result", &json!(res));
                    }
                    UserEvent::FontsListed(fonts) => {
                        state.emit(wv, "fonts_listed", &json!(fonts));
                    }
                    UserEvent::ExportFinished {
                        doc_version,
                        result,
                    } => {
                        state.emit(wv, "busy", &json!({ "busy": false }));
                        if doc_version != state.doc_version {
                            return;
                        }
                        match result {
                            Ok(out_path) => {
                                let name = out_path
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .map(strip_bidi_controls)
                                    .unwrap_or_else(|| "export.csv".to_string());
                                let msg = state.localizer.t_fmt(
                                    "caelcsv.toast.exported_csv",
                                    &[("name", name.as_str())],
                                );
                                state.emit(wv, "toast", &json!({ "message": msg }));
                            }
                            Err(msg) => {
                                state.emit_notice(
                                    wv,
                                    "error",
                                    state.localizer.t("caelcsv.dialog.export_failed_title"),
                                    &msg,
                                );
                            }
                        }
                    }
                    UserEvent::CloseRequested => {
                        state.guard_dirty_then(&proxy, &window, wv, DeferredAction::CloseWindow);
                    }
                    UserEvent::ForceClose => {
                        flush_window_and_config(&window, &mut state.cfg_writer);
                        *control_flow = ControlFlow::Exit;
                    }
                }
            }
            Event::LoopDestroyed => {
                // Spec-required teardown order: flush config, drop WebView & WebContext, then clean ephemeral profile.
                state.cfg_writer.flush();
                drop(webview_opt.take());
                drop(web_context_opt.take());
                ephemeral_guard.cleanup_now();
            }
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn try_create_dir_symlink(target: &Path, link: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(windows)]
    fn try_create_dir_symlink(target: &Path, link: &Path) -> bool {
        match std::os::windows::fs::symlink_dir(target, link) {
            Ok(()) => true,
            Err(err) if err.raw_os_error() == Some(1314) => {
                eprintln!("Skipping symlink test on Windows without symlink privilege: {err}");
                false
            }
            Err(err) => {
                eprintln!("Skipping symlink test on Windows: {err}");
                false
            }
        }
    }

    #[test]
    fn ensure_safe_dir_rejects_unc_and_device_paths() {
        for bad in [
            r"\\server\share\Cael\CaelCSV\locales",
            r"\\?\UNC\server\share\Cael\CaelCSV\locales",
            r"//server/share/Cael/CaelCSV/locales",
            r"\\.\pipe\caelcsv",
        ] {
            let p = Path::new(bad);
            assert!(
                ensure_safe_dir(p).is_err(),
                "expected UNC/device rejection for {bad}"
            );
        }
    }

    #[test]
    fn ensure_safe_dir_rejects_ntfs_ads_colon() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ads = tmp
            .path()
            .join("Cael")
            .join("CaelCSV")
            .join("locales:stream");
        assert!(ensure_safe_dir(&ads).is_err());
        assert!(ensure_safe_dir(Path::new(r"C:\safe\Cael\CaelCSV\locales:ads")).is_err());
    }

    #[test]
    fn ensure_safe_dir_creates_and_accepts_regular_dir() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let target = tmp.path().join("Cael").join("CaelCSV").join("locales");
        assert!(ensure_safe_dir_with_base(Some(tmp.path()), &target).is_ok());
        assert!(target.is_dir());
        assert!(ensure_safe_dir_with_base(Some(tmp.path()), &target).is_ok());
    }

    #[test]
    fn ensure_safe_dir_rejects_regular_file() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let app_dir = tmp.path().join("Cael").join("CaelCSV");
        std::fs::create_dir_all(&app_dir).expect("create app dir");
        let file_path = app_dir.join("locales");
        std::fs::write(&file_path, b"not a directory").expect("write file");
        assert!(ensure_safe_dir_with_base(Some(tmp.path()), &file_path).is_err());
    }

    #[test]
    fn ensure_safe_dir_rejects_symlink_in_app_owned_tail() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let real_dir = tmp.path().join("outside");
        std::fs::create_dir_all(&real_dir).expect("create real dir");
        let pub_link = tmp.path().join("Cael");
        if !try_create_dir_symlink(&real_dir, &pub_link) {
            return;
        }
        let target = pub_link.join("CaelCSV").join("locales");
        assert!(ensure_safe_dir_with_base(Some(tmp.path()), &target).is_err());
        assert!(
            !real_dir.join("CaelCSV").exists(),
            "create_dir_all must not follow a symlinked publisher dir"
        );
    }

    #[test]
    fn ensure_safe_dir_rejects_symlink_leaf() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let real_dir = tmp.path().join("real_locales");
        std::fs::create_dir_all(&real_dir).expect("create real dir");
        let app_dir = tmp.path().join("Cael").join("CaelCSV");
        std::fs::create_dir_all(&app_dir).expect("create app dir");
        let leaf_link = app_dir.join("locales");
        if !try_create_dir_symlink(&real_dir, &leaf_link) {
            return;
        }
        assert!(ensure_safe_dir_with_base(Some(tmp.path()), &leaf_link).is_err());
    }
}
