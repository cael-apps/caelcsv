//! CaelCSV core library: streaming CSV/TSV indexer, query engine, column profiler,
//! formula-safe export, configuration, HTML shell, and IPC protocol types.

pub mod config;
pub mod editor;
pub mod engine;
pub mod export;
pub mod html;
pub mod i18n;
pub mod ipc;

use cael_core::AppMeta;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub const APP_META: AppMeta = AppMeta {
    display_name: "CaelCSV",
    slug: "caelcsv",
    winget_id: "Cael.CaelCSV",
    repo_owner: "cael-apps",
    repo_slug: "caelcsv",
    description: "Fast, offline CSV, TSV & delimited-table viewer, filterable grid, column profiler, and formula-safe exporter.",
    prog_id: "CaelCsv.Document",
    file_type_name: "CSV Document",
    file_extensions: &[".csv", ".tsv"],
    mime_types: &["text/csv", "text/tab-separated-values"],
    desktop_categories: "Utility;Viewer;",
};
