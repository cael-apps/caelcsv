#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use cael_core::metrics::sample_memory_metrics;
use cael_core::single_instance;
use cael_core::themes;
use cael_core::updater;
use cael_core::util::{canonical_local_regular_file, strip_bidi_controls};
use cael_core::windows_assoc;
#[cfg(target_os = "windows")]
use cael_shell::appearance::effective_dark;
use cael_shell::appearance::{apply_window_appearance, effective_theme_str, ThemeMode};
use cael_shell::config_store::{load_from, DebouncedConfigWriter};
use cael_shell::csp::safe_json_for_script_tag;
use cael_shell::dialog::{AppDialogSpec, PendingDialogGuard};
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
use cael_ui::get_asset;
use caelcsv::config::CaelCsvConfig;
use caelcsv::engine::{parse_delimiter_choice, CsvDocument, CsvError, QueryParams, MAX_ROW_SLICE};
use caelcsv::export::{export_filtered_csv_default, format_safe_cell, format_safe_csv_row};
use caelcsv::html::{build_index_html, HtmlShellParams};
use caelcsv::ipc::{
    is_same_app_origin, normalize_asset_path, parse_ipc_message, IncomingMessage,
    MAX_IPC_MESSAGE_BYTES,
};
use caelcsv::{APP_META, APP_VERSION};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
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
    ExportFinished {
        doc_version: u64,
        result: Result<PathBuf, String>,
    },
    CloseRequested,
}

struct CliArgs {
    new_window: bool,
    file_path: Option<PathBuf>,
}

enum CliOutcome {
    Exit(i32),
    Run(CliArgs),
}

fn print_help() {
    println!(
        "{} v{}\n{}\n\nUsage: {} [OPTIONS] [FILE]\n\nOptions:\n  -h, --help         Show this help message and exit\n  -V, --version      Show version information and exit\n      --new-window   Always launch a new window instead of reusing an existing one\n      --register     Register file associations for .csv and .tsv\n      --unregister   Remove file associations for .csv and .tsv",
        APP_META.display_name, APP_VERSION, APP_META.description, APP_META.slug
    );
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
                        print_help();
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
                        return match windows_assoc::register(&APP_META) {
                            Ok(()) => CliOutcome::Exit(0),
                            Err(e) => {
                                eprintln!("Failed to register associations: {e}");
                                CliOutcome::Exit(1)
                            }
                        };
                    }
                    "--unregister" => {
                        return match windows_assoc::unregister(&APP_META) {
                            Ok(()) => CliOutcome::Exit(0),
                            Err(e) => {
                                eprintln!("Failed to unregister associations: {e}");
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

struct AppState {
    cfg: CaelCsvConfig,
    cfg_writer: DebouncedConfigWriter<CaelCsvConfig>,
    doc_version: u64,
    active_load_id: Arc<AtomicU64>,
    active_query_id: Arc<AtomicU64>,
    active_profile_id: Arc<AtomicU64>,
    current_doc: Option<Arc<CsvDocument>>,
    current_path: Option<PathBuf>,
    delimiter_override: Option<u8>,
    has_header: bool,
    filtered_indices: Option<Arc<Vec<u32>>>,
    last_query_id: u64,
    pending_cli_path: Option<PathBuf>,
    pending_dialogs: PendingDialogGuard<String>,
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
        let themes = themes::list_themes(&APP_META);
        let theme_css = themes::resolve_theme_css(&APP_META, &self.cfg.color_theme);
        self.emit(
            webview,
            "config_changed",
            &json!({
                "effectiveTheme": eff_theme,
                "themeMode": self.cfg.theme_mode_str(),
                "colorTheme": self.cfg.color_theme,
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
                "isRegistered": windows_assoc::is_registered(&APP_META),
                "themes": themes,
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
                "Cannot Open File",
                "For security or validity reasons, this file could not be opened.",
                Some(&format!("{err:?}")),
            );
            return;
        }

        self.doc_version = self.doc_version.wrapping_add(1).max(1);
        let version = self.doc_version;
        self.active_load_id.store(version, Ordering::Relaxed);
        self.active_query_id.fetch_add(1, Ordering::Relaxed);
        self.active_profile_id.fetch_add(1, Ordering::Relaxed);
        self.delimiter_override = delimiter_override;
        self.has_header = has_header;
        self.current_path = Some(path.clone());
        self.filtered_indices = None;
        self.last_query_id = 0;

        let display_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| {
                strip_bidi_controls(s)
                    .chars()
                    .filter(|c| !c.is_control() && !matches!(*c, '\u{2028}' | '\u{2029}'))
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "table.csv".to_string());
        window.set_title(&format!("{} - {display_name}", APP_META.display_name));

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

        if params.is_identity() {
            self.filtered_indices = None;
            let count = doc.data_row_count();
            self.emit(
                webview,
                "query_ready",
                &json!({
                    "doc_version": doc_version,
                    "query_id": query_id,
                    "filtered_count": count,
                    "total_count": count,
                }),
            );
            return;
        }

        self.emit(
            webview,
            "busy",
            &json!({
                "busy": true,
                "label": "Filtering / sorting…"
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
                    let data = doc.read_data_rows_by_indices(slice).unwrap_or_default();
                    let nums: Vec<usize> = slice.iter().map(|&i| i as usize + 1).collect();
                    (data, nums, total)
                }
            }
            None => {
                let total = doc.data_row_count();
                let data = doc.row_slice(start, clamped_count).unwrap_or_default();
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

    fn get_view_row(&self, doc: &CsvDocument, view_row: usize) -> Option<Vec<String>> {
        let data_idx = match self.filtered_indices.as_ref() {
            Some(indices) => *indices.get(view_row)? as usize,
            None => view_row,
        };
        doc.get_data_row(data_idx).ok().flatten()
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
                if let Some(picked) = rfd::FileDialog::new()
                    .set_title("Open CSV / TSV File")
                    .add_filter("Delimited Tables", &["csv", "tsv", "txt"])
                    .add_filter("All Files", &["*"])
                    .pick_file()
                {
                    let has_header = self.cfg.has_header_default;
                    self.start_load(proxy, webview, window, picked, None, has_header);
                }
            }
            IncomingMessage::OpenPath { path } => {
                let has_header = self.cfg.has_header_default;
                self.start_load(
                    proxy,
                    webview,
                    window,
                    PathBuf::from(path),
                    None,
                    has_header,
                );
            }
            IncomingMessage::Reload { doc_version } => {
                if doc_version == self.doc_version {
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
            }
            IncomingMessage::SetDelimiter {
                doc_version,
                delimiter,
            } => {
                if doc_version == self.doc_version {
                    if let Some(path) = self.current_path.clone() {
                        let delim_override = if delimiter == "auto" {
                            None
                        } else {
                            parse_delimiter_choice(&delimiter)
                        };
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
            }
            IncomingMessage::SetHasHeader {
                doc_version,
                has_header,
            } => {
                if doc_version == self.doc_version {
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
                            "Copied cell (formula-safe)."
                        } else {
                            "Copied raw cell value."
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
                            row.iter()
                                .map(|c| caelcsv::export::format_csv_field(c))
                                .collect::<Vec<_>>()
                                .join(",")
                        };
                        let toast = if safe {
                            "Copied row as formula-safe CSV."
                        } else {
                            "Copied raw row as CSV."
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
                let Some(doc) = self.current_doc.clone() else {
                    return;
                };
                let suggested = doc
                    .path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(|stem| format!("{}-export.csv", strip_bidi_controls(stem)))
                    .unwrap_or_else(|| "export.csv".to_string());
                if let Some(target) = rfd::FileDialog::new()
                    .set_title("Export Filtered CSV (Formula-Safe)")
                    .set_file_name(&suggested)
                    .add_filter("CSV Document", &["csv"])
                    .save_file()
                {
                    let indices = self.filtered_indices.clone();
                    let tx = proxy.clone();
                    self.emit(
                        webview,
                        "busy",
                        &json!({ "busy": true, "label": "Exporting CSV…" }),
                    );
                    let _ = std::thread::Builder::new()
                        .name("caelcsv-export".to_string())
                        .spawn(move || {
                            let res = export_filtered_csv_default(
                                &doc,
                                indices.as_deref().map(Vec::as_slice),
                                &target,
                            )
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
                        "External Link Blocked",
                        "Refused unsafe external URL.",
                        None,
                    );
                    return;
                }
                let id = self.pending_dialogs.alloc_id();
                self.pending_dialogs
                    .set(id, self.doc_version, 0, trimmed.to_string());
                let spec = AppDialogSpec::confirm_external_link(id, trimmed);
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
                            "Registered file associations for .csv and .tsv."
                        } else {
                            "Removed file associations."
                        };
                        self.emit(webview, "toast", &json!({ "message": msg }));
                    }
                    Err(e) => {
                        self.emit_error(webview, "File Association Error", &e, None);
                    }
                }
            }
            IncomingMessage::OpenDefaultApps => {
                let _ = windows_assoc::open_default_apps_settings();
            }
            IncomingMessage::OpenConfigDir => {
                let dir = APP_META.config_dir();
                let _ = std::fs::create_dir_all(&dir);
                let _ = windows_assoc::open_folder(&dir);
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
                                    "Cannot Reveal File",
                                    "The file could not be revealed because it is missing or blocked.",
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
                    &json!({ "message": "Cleared recent files." }),
                );
            }
            IncomingMessage::CloseWindow => {
                let _ = proxy.send_event(UserEvent::CloseRequested);
            }
            IncomingMessage::DialogResponse { id, choice } => {
                if let Some(url) =
                    self.pending_dialogs
                        .take_matching(id, self.doc_version, 0, |_| false)
                {
                    if choice == "open" {
                        if let Err(e) = windows_assoc::open_external_url(&url) {
                            self.emit_error(webview, "External Link Blocked", &e, None);
                        }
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
    initial_error: Option<&str>,
) -> Response<std::borrow::Cow<'static, [u8]>> {
    let clean = normalize_asset_path(req_path);
    if let Some(asset) = get_asset(clean) {
        return Response::builder()
            .status(StatusCode::OK)
            .header(CONTENT_TYPE, asset.mime)
            .header("X-Content-Type-Options", "nosniff")
            .header("Cache-Control", "no-store")
            .body(std::borrow::Cow::Borrowed(asset.bytes))
            .unwrap();
    }
    match clean {
        "/" | "/index.html" => {
            let system_dark = windows_assoc::is_system_dark_mode();
            let themes = themes::list_themes(&APP_META);
            let html = build_index_html(&HtmlShellParams {
                cfg,
                system_dark,
                version: APP_VERSION,
                themes: &themes,
                is_registered: windows_assoc::is_registered(&APP_META),
                initial_error,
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
            serve_protocol_asset(request.uri().path(), &initial_cfg, None)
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

    let mut state = AppState {
        cfg,
        cfg_writer: DebouncedConfigWriter::new(cfg_path),
        doc_version: 0,
        active_load_id: Arc::new(AtomicU64::new(0)),
        active_query_id: Arc::new(AtomicU64::new(0)),
        active_profile_id: Arc::new(AtomicU64::new(0)),
        current_doc: None,
        current_path: None,
        delimiter_override: None,
        has_header: true,
        filtered_indices: None,
        last_query_id: 0,
        pending_cli_path: args.file_path,
        pending_dialogs: PendingDialogGuard::new(),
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
                                let has_header = state.cfg.has_header_default;
                                state.start_load(&proxy, wv, &window, p, None, has_header);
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
                                state.current_doc = Some(doc);
                                state.filtered_indices = None;
                                state.last_query_id = 0;
                                state.record_recent(wv, &doc_path);
                                let delim_override_str = match state.delimiter_override {
                                    None => "auto",
                                    Some(b',') => ",",
                                    Some(b'\t') => "tab",
                                    Some(b';') => ";",
                                    Some(b'|') => "|",
                                    Some(_) => "auto",
                                };
                                state.emit(
                                    wv,
                                    "doc_loaded",
                                    &json!({
                                        "doc_version": doc_version,
                                        "query_id": 0,
                                        "delimiter_override": delim_override_str,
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
                                    "Failed to Open File",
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
                                state.filtered_indices = opt_indices.map(Arc::new);
                                state.emit(
                                    wv,
                                    "query_ready",
                                    &json!({
                                        "doc_version": doc_version,
                                        "query_id": query_id,
                                        "filtered_count": filtered_count,
                                        "total_count": total_count,
                                    }),
                                );
                            }
                            Err(CsvError::Cancelled) => {}
                            Err(err) => {
                                state.emit(wv, "busy", &json!({ "busy": false }));
                                state.emit_error(wv, "Query Error", &err.to_string(), None);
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
                                state.emit_error(wv, "Profile Error", &err.to_string(), None);
                            }
                        }
                    }
                    UserEvent::UpdateFinished(res) => {
                        state.emit(wv, "update_result", &json!(res));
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
                                state.emit(
                                    wv,
                                    "toast",
                                    &json!({ "message": format!("Exported formula-safe CSV to {name}.") }),
                                );
                            }
                            Err(msg) => {
                                state.emit_notice(wv, "error", "Export Failed", &msg);
                            }
                        }
                    }
                    UserEvent::CloseRequested => {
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
