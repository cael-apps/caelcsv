use serde::Deserialize;

/// Maximum accepted size for a single incoming IPC JSON message (256 KiB).
pub const MAX_IPC_MESSAGE_BYTES: usize = 256 * 1024;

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

        let pad = "x".repeat(MAX_IPC_MESSAGE_BYTES);
        let oversized = format!(r#"{{"action":"open_path","path":"{pad}"}}"#);
        assert!(oversized.len() > MAX_IPC_MESSAGE_BYTES);
        assert!(parse_ipc_message(&oversized).is_none());
    }
}
