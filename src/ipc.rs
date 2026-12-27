use serde::Deserialize;

/// Maximum accepted size for a single incoming IPC JSON message (1 MiB).
pub const MAX_IPC_MESSAGE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum IncomingMessage {
    Ready,
    OpenDialog,
    OpenPath {
        path: String,
    },
    Reload {
        doc_version: u64,
    },
    SetDelimiter {
        doc_version: u64,
        delimiter: String,
    },
    SetHasHeader {
        doc_version: u64,
        has_header: bool,
    },
    RequestRows {
        doc_version: u64,
        query_id: u64,
        start: usize,
        count: usize,
    },
    Query {
        doc_version: u64,
        query_id: u64,
        filter_text: String,
        filter_column: Option<usize>,
        sort_column: Option<usize>,
        sort_desc: bool,
        case_sensitive: bool,
    },
    RequestProfile {
        doc_version: u64,
        profile_id: u64,
    },
    CopyCell {
        doc_version: u64,
        query_id: u64,
        view_row: usize,
        col: usize,
        safe: bool,
    },
    CopyRow {
        doc_version: u64,
        query_id: u64,
        view_row: usize,
        safe: bool,
    },
    ExportCsv {
        doc_version: u64,
        query_id: u64,
    },
    SetConfig {
        key: String,
        value: serde_json::Value,
    },
    CycleThemeMode,
    ToggleAlwaysOnTop,
    CheckUpdates,
    OpenExternal {
        url: String,
    },
    RegisterAssoc {
        register: bool,
    },
    OpenDefaultApps,
    OpenConfigDir,
    OpenThemesFolder,
    ReloadThemes,
    ExportTheme,
    ListFonts,
    ReloadFonts,
    OpenFontsFolder,
    SetLanguage {
        language: String,
    },
    ReloadLocales,
    OpenLocalesFolder,
    ExportLocaleTemplate {
        mode: String,
    },
    RequestMemoryMetrics,
    RevealCurrentFile {
        doc_version: u64,
    },
    ClearRecentFiles,
    CloseWindow,
    DialogResponse {
        id: u64,
        choice: String,
    },
    ToggleFullscreen,
    NewUntitled,
    Save {
        doc_version: u64,
    },
    SaveAs {
        doc_version: u64,
    },
    EditCell {
        doc_version: u64,
        query_id: u64,
        view_row: usize,
        col: usize,
        value: String,
        #[serde(default)]
        move_dir: Option<String>,
    },
    InsertRow {
        doc_version: u64,
        query_id: u64,
        #[serde(default)]
        view_row: Option<usize>,
        position: String,
    },
    DeleteRow {
        doc_version: u64,
        query_id: u64,
        view_row: usize,
    },
    InsertColumn {
        doc_version: u64,
        col: usize,
        position: String,
        #[serde(default)]
        name: Option<String>,
    },
    DeleteColumn {
        doc_version: u64,
        col: usize,
    },
    RenameColumn {
        doc_version: u64,
        col: usize,
        name: String,
    },
    Undo {
        doc_version: u64,
    },
    Redo {
        doc_version: u64,
    },
    ResolveConflict {
        doc_version: u64,
        resolution: String,
    },
    CopyRange {
        doc_version: u64,
        query_id: u64,
        r0: usize,
        r1: usize,
        c0: usize,
        c1: usize,
        safe: bool,
        #[serde(default)]
        format: Option<String>,
    },
    ClearRange {
        doc_version: u64,
        query_id: u64,
        r0: usize,
        r1: usize,
        c0: usize,
        c1: usize,
    },
    PasteGrid {
        doc_version: u64,
        query_id: u64,
        start_view_row: usize,
        start_col: usize,
        raw_text: String,
        #[serde(default)]
        expand_grid: bool,
    },
    FindMatch {
        doc_version: u64,
        query_id: u64,
        needle: String,
        column: Option<usize>,
        case_sensitive: bool,
        whole_cell: bool,
        from_view_row: Option<usize>,
        from_col: Option<usize>,
        backwards: bool,
    },
    ReplaceCurrent {
        doc_version: u64,
        query_id: u64,
        view_row: usize,
        col: usize,
        needle: String,
        replacement: String,
        column: Option<usize>,
        case_sensitive: bool,
        whole_cell: bool,
    },
    ReplaceAll {
        doc_version: u64,
        query_id: u64,
        needle: String,
        replacement: String,
        column: Option<usize>,
        case_sensitive: bool,
        whole_cell: bool,
    },
}

/// Parses an incoming IPC JSON message after enforcing `MAX_IPC_MESSAGE_BYTES`.
pub fn parse_ipc_message(raw: &str) -> Option<IncomingMessage> {
    if raw.len() > MAX_IPC_MESSAGE_BYTES {
        return None;
    }
    serde_json::from_str(raw).ok()
}

/// Validates that a custom-protocol request URI path is clean and returns the matching
/// normalized route path (stripping query string).
pub fn normalize_asset_path(raw_path: &str) -> &str {
    let clean = raw_path.split('?').next().unwrap_or(raw_path);
    if clean.is_empty() {
        "/"
    } else {
        clean
    }
}

/// Returns `true` if `url` belongs strictly to our own custom-protocol app origin.
/// Does NOT permit `about:blank`.
pub fn is_same_app_origin(url: &str, app_origin: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || app_origin.is_empty() {
        return false;
    }
    let origin_lower = app_origin.to_ascii_lowercase();
    let url_lower = trimmed.to_ascii_lowercase();
    if url_lower == origin_lower {
        return true;
    }
    if let Some(rest) = url_lower.strip_prefix(&origin_lower) {
        return rest.starts_with('/') || rest.starts_with('?') || rest.starts_with('#');
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_same_app_origin_blocks_lookalikes_about_blank_and_external() {
        assert!(is_same_app_origin(
            "http://caelcsv.localhost",
            "http://caelcsv.localhost"
        ));
        assert!(is_same_app_origin(
            "http://caelcsv.localhost/app.js",
            "http://caelcsv.localhost"
        ));
        assert!(!is_same_app_origin(
            "about:blank",
            "http://caelcsv.localhost"
        ));
        assert!(!is_same_app_origin(
            "http://caelcsv.localhost.evil.com/",
            "http://caelcsv.localhost"
        ));
        assert!(!is_same_app_origin(
            "https://example.com/",
            "http://caelcsv.localhost"
        ));
        assert!(!is_same_app_origin(
            "javascript:alert(1)",
            "http://caelcsv.localhost"
        ));
    }

    #[test]
    fn test_incoming_message_deserialization_and_size_cap() {
        let parsed = parse_ipc_message(
            r#"{"action":"query","doc_version":2,"query_id":5,"filter_text":"abc","filter_column":null,"sort_column":1,"sort_desc":true,"case_sensitive":false}"#,
        )
        .unwrap();
        assert!(matches!(
            parsed,
            IncomingMessage::Query {
                doc_version: 2,
                query_id: 5,
                ..
            }
        ));

        assert!(parse_ipc_message(r#"{"action":"bogus"}"#).is_none());
        assert!(matches!(
            parse_ipc_message(r#"{"action":"clear_recent_files"}"#),
            Some(IncomingMessage::ClearRecentFiles)
        ));
        assert!(matches!(
            parse_ipc_message(r#"{"action":"close_window"}"#),
            Some(IncomingMessage::CloseWindow)
        ));
        assert!(matches!(
            parse_ipc_message(r#"{"action":"reveal_current_file","doc_version":3}"#),
            Some(IncomingMessage::RevealCurrentFile { doc_version: 3 })
        ));
        assert!(matches!(
            parse_ipc_message(r#"{"action":"new_untitled"}"#),
            Some(IncomingMessage::NewUntitled)
        ));
        assert!(matches!(
            parse_ipc_message(r#"{"action":"save","doc_version":4}"#),
            Some(IncomingMessage::Save { doc_version: 4 })
        ));
        assert!(matches!(
            parse_ipc_message(r#"{"action":"save_as","doc_version":4}"#),
            Some(IncomingMessage::SaveAs { doc_version: 4 })
        ));
        assert!(matches!(
            parse_ipc_message(
                r#"{"action":"edit_cell","doc_version":4,"query_id":1,"view_row":2,"col":3,"value":"hi","move_dir":"down"}"#
            ),
            Some(IncomingMessage::EditCell {
                doc_version: 4,
                query_id: 1,
                view_row: 2,
                col: 3,
                ..
            })
        ));
        assert!(matches!(
            parse_ipc_message(
                r#"{"action":"insert_row","doc_version":4,"query_id":0,"view_row":1,"position":"below"}"#
            ),
            Some(IncomingMessage::InsertRow {
                doc_version: 4,
                view_row: Some(1),
                ..
            })
        ));
        assert!(matches!(
            parse_ipc_message(
                r#"{"action":"delete_row","doc_version":4,"query_id":0,"view_row":1}"#
            ),
            Some(IncomingMessage::DeleteRow {
                doc_version: 4,
                view_row: 1,
                ..
            })
        ));
        assert!(matches!(
            parse_ipc_message(
                r#"{"action":"insert_column","doc_version":4,"col":0,"position":"right","name":"Notes"}"#
            ),
            Some(IncomingMessage::InsertColumn {
                doc_version: 4,
                col: 0,
                ..
            })
        ));
        assert!(matches!(
            parse_ipc_message(r#"{"action":"delete_column","doc_version":4,"col":2}"#),
            Some(IncomingMessage::DeleteColumn {
                doc_version: 4,
                col: 2
            })
        ));
        assert!(matches!(
            parse_ipc_message(
                r#"{"action":"rename_column","doc_version":4,"col":1,"name":"Title"}"#
            ),
            Some(IncomingMessage::RenameColumn {
                doc_version: 4,
                col: 1,
                ..
            })
        ));
        assert!(matches!(
            parse_ipc_message(r#"{"action":"undo","doc_version":4}"#),
            Some(IncomingMessage::Undo { doc_version: 4 })
        ));
        assert!(matches!(
            parse_ipc_message(r#"{"action":"redo","doc_version":4}"#),
            Some(IncomingMessage::Redo { doc_version: 4 })
        ));
        assert!(matches!(
            parse_ipc_message(
                r#"{"action":"resolve_conflict","doc_version":4,"resolution":"keep"}"#
            ),
            Some(IncomingMessage::ResolveConflict { doc_version: 4, .. })
        ));
        assert!(matches!(
            parse_ipc_message(
                r#"{"action":"copy_range","doc_version":4,"query_id":1,"r0":0,"r1":2,"c0":1,"c1":3,"safe":true,"format":"tsv"}"#
            ),
            Some(IncomingMessage::CopyRange {
                doc_version: 4,
                query_id: 1,
                r0: 0,
                r1: 2,
                c0: 1,
                c1: 3,
                safe: true,
                ..
            })
        ));
        assert!(matches!(
            parse_ipc_message(
                r#"{"action":"clear_range","doc_version":4,"query_id":1,"r0":0,"r1":1,"c0":0,"c1":2}"#
            ),
            Some(IncomingMessage::ClearRange {
                doc_version: 4,
                r1: 1,
                c1: 2,
                ..
            })
        ));
        assert!(matches!(
            parse_ipc_message(
                r#"{"action":"paste_grid","doc_version":4,"query_id":1,"start_view_row":0,"start_col":1,"raw_text":"a\tb\n1\t2","expand_grid":true}"#
            ),
            Some(IncomingMessage::PasteGrid {
                doc_version: 4,
                start_col: 1,
                expand_grid: true,
                ..
            })
        ));
        assert!(matches!(
            parse_ipc_message(
                r#"{"action":"find_match","doc_version":4,"query_id":0,"needle":"foo","column":null,"case_sensitive":false,"whole_cell":true,"from_view_row":0,"from_col":0,"backwards":false}"#
            ),
            Some(IncomingMessage::FindMatch {
                doc_version: 4,
                whole_cell: true,
                ..
            })
        ));
        assert!(matches!(
            parse_ipc_message(
                r#"{"action":"replace_current","doc_version":4,"query_id":0,"view_row":1,"col":2,"needle":"a","replacement":"b","column":null,"case_sensitive":false,"whole_cell":false}"#
            ),
            Some(IncomingMessage::ReplaceCurrent {
                doc_version: 4,
                view_row: 1,
                col: 2,
                ..
            })
        ));
        assert!(matches!(
            parse_ipc_message(
                r#"{"action":"replace_all","doc_version":4,"query_id":0,"needle":"a","replacement":"b","column":0,"case_sensitive":true,"whole_cell":false}"#
            ),
            Some(IncomingMessage::ReplaceAll {
                doc_version: 4,
                column: Some(0),
                case_sensitive: true,
                ..
            })
        ));

        let pad = "x".repeat(MAX_IPC_MESSAGE_BYTES);
        let oversized = format!(r#"{{"action":"open_path","path":"{pad}"}}"#);
        assert!(oversized.len() > MAX_IPC_MESSAGE_BYTES);
        assert!(parse_ipc_message(&oversized).is_none());
    }

    #[test]
    fn test_parse_i18n_ipc_messages() {
        match parse_ipc_message(r#"{"action":"set_language","language":"ar"}"#) {
            Some(IncomingMessage::SetLanguage { language }) => assert_eq!(language, "ar"),
            other => panic!("expected SetLanguage, got {other:?}"),
        }
        assert!(matches!(
            parse_ipc_message(r#"{"action":"reload_locales"}"#),
            Some(IncomingMessage::ReloadLocales)
        ));
        assert!(matches!(
            parse_ipc_message(r#"{"action":"open_locales_folder"}"#),
            Some(IncomingMessage::OpenLocalesFolder)
        ));
        match parse_ipc_message(r#"{"action":"export_locale_template","mode":"english"}"#) {
            Some(IncomingMessage::ExportLocaleTemplate { mode }) => assert_eq!(mode, "english"),
            other => panic!("expected ExportLocaleTemplate, got {other:?}"),
        }
    }

    #[test]
    fn test_parse_font_ipc_messages() {
        assert!(matches!(
            parse_ipc_message(r#"{"action":"list_fonts"}"#),
            Some(IncomingMessage::ListFonts)
        ));
        assert!(matches!(
            parse_ipc_message(r#"{"action":"reload_fonts"}"#),
            Some(IncomingMessage::ReloadFonts)
        ));
        assert!(matches!(
            parse_ipc_message(r#"{"action":"open_fonts_folder"}"#),
            Some(IncomingMessage::OpenFontsFolder)
        ));
        assert!(matches!(
            parse_ipc_message(r#"{"action":"open_themes_folder"}"#),
            Some(IncomingMessage::OpenThemesFolder)
        ));
        assert!(matches!(
            parse_ipc_message(r#"{"action":"reload_themes"}"#),
            Some(IncomingMessage::ReloadThemes)
        ));
        assert!(matches!(
            parse_ipc_message(r#"{"action":"export_theme"}"#),
            Some(IncomingMessage::ExportTheme)
        ));
    }
}
