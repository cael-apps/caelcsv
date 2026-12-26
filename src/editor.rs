use crate::engine::{
    delimiter_label, field_matches, parse_sort_number, sort_matched_indices, ColumnProfileAcc,
    CsvDocument, CsvError, DocumentSummary, LineEndingStyle, ParseDiagnostics, QueryParams,
    TableProfile, CANCEL_CHECK_INTERVAL, MAX_COLUMNS, MAX_EDITABLE_ROWS, MAX_FILE_BYTES,
    MAX_PROFILED_COLUMNS,
};
use crate::export::format_delimited_row;
use cael_core::storage::{
    atomic_write_file, compute_fingerprint, normalize_save_as_path, ContentFingerprint,
};
use cael_core::util::{contains_bidi_control, strip_bidi_controls};
use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const MAX_UNDO_ENTRIES: usize = 200;
pub const MAX_UNDO_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_CELL_EDIT_BYTES: usize = 200 * 1024;
pub const DEFAULT_UNTITLED_ROWS: usize = 10;
pub const DEFAULT_UNTITLED_COLS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndoRedoKind {
    Cell,
    InsertRow,
    DeleteRow,
    InsertColumn,
    DeleteColumn,
    RenameColumn,
    ToggleHeader,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnShift {
    Inserted(usize),
    Deleted(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoRedoOutcome {
    pub kind: UndoRedoKind,
    pub focus_row: Option<usize>,
    pub focus_col: Option<usize>,
    pub col_shift: Option<ColumnShift>,
}

/// Compact delta command stored in [`UndoStack`] so undo/redo never snapshots full tables
/// and preserves exact ragged row lengths when reverting edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditCommand {
    SetCell {
        row: usize,
        col: usize,
        old_value: Option<String>,
        old_row_len: usize,
        new_value: String,
    },
    InsertRow {
        index: usize,
        row: Vec<String>,
    },
    DeleteRow {
        index: usize,
        row: Vec<String>,
    },
    InsertColumn {
        index: usize,
        header: String,
    },
    DeleteColumn {
        index: usize,
        header: String,
        /// Sparse `(row_idx, removed_value)` entries for rows where `row.len() > index`.
        cells: Vec<(usize, String)>,
        old_col_count: usize,
    },
    RenameColumn {
        index: usize,
        old_name: String,
        new_name: String,
    },
    ToggleHasHeader {
        new_has_header: bool,
        prev_headers: Vec<String>,
        moved_row: Option<Vec<String>>,
    },
}

impl EditCommand {
    pub fn approx_bytes(&self) -> usize {
        const FIXED: usize = 64;
        match self {
            EditCommand::SetCell {
                old_value,
                new_value,
                ..
            } => FIXED + old_value.as_ref().map_or(0, String::len) + new_value.len(),
            EditCommand::InsertRow { row, .. } | EditCommand::DeleteRow { row, .. } => {
                FIXED + row.iter().map(|s| s.len() + 24).sum::<usize>()
            }
            EditCommand::InsertColumn { header, .. } => FIXED + header.len(),
            EditCommand::DeleteColumn { header, cells, .. } => {
                FIXED
                    + header.len()
                    + cells
                        .iter()
                        .map(|(_, s)| s.len() + std::mem::size_of::<usize>() + 24)
                        .sum::<usize>()
            }
            EditCommand::RenameColumn {
                old_name, new_name, ..
            } => FIXED + old_name.len() + new_name.len(),
            EditCommand::ToggleHasHeader {
                prev_headers,
                moved_row,
                ..
            } => {
                FIXED
                    + prev_headers.iter().map(|s| s.len() + 24).sum::<usize>()
                    + moved_row
                        .as_ref()
                        .map_or(0, |r| r.iter().map(|s| s.len() + 24).sum::<usize>())
            }
        }
    }
}

/// Bounded undo/redo stack enforcing both entry-count and byte-budget caps, with
/// `saved_cursor` tracking so undoing back to the saved state clears dirty automatically.
#[derive(Debug, Clone)]
pub struct UndoStack {
    undo: VecDeque<EditCommand>,
    redo: VecDeque<EditCommand>,
    undo_bytes: usize,
    redo_bytes: usize,
    saved_cursor: Option<usize>,
    max_entries: usize,
    max_bytes: usize,
}

impl Default for UndoStack {
    fn default() -> Self {
        Self::with_limits(MAX_UNDO_ENTRIES, MAX_UNDO_BYTES)
    }
}

impl UndoStack {
    pub fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            undo: VecDeque::new(),
            redo: VecDeque::new(),
            undo_bytes: 0,
            redo_bytes: 0,
            saved_cursor: Some(0),
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1),
        }
    }

    pub fn push(&mut self, cmd: EditCommand) {
        self.redo.clear();
        self.redo_bytes = 0;

        if self.saved_cursor.is_some_and(|c| c > self.undo.len()) {
            self.saved_cursor = None;
        }

        let cmd_bytes = cmd.approx_bytes();
        if cmd_bytes > self.max_bytes {
            self.undo.clear();
            self.undo_bytes = 0;
            self.saved_cursor = None;
            return;
        }

        self.undo_bytes = self.undo_bytes.saturating_add(cmd_bytes);
        self.undo.push_back(cmd);

        while self.undo.len() > self.max_entries || self.undo_bytes > self.max_bytes {
            if let Some(evicted) = self.undo.pop_front() {
                self.undo_bytes = self.undo_bytes.saturating_sub(evicted.approx_bytes());
                self.saved_cursor = match self.saved_cursor {
                    Some(0) | None => None,
                    Some(c) => Some(c - 1),
                };
            } else {
                break;
            }
        }
    }

    pub fn pop_undo(&mut self) -> Option<EditCommand> {
        let cmd = self.undo.pop_back()?;
        self.undo_bytes = self.undo_bytes.saturating_sub(cmd.approx_bytes());
        Some(cmd)
    }

    pub fn push_redo(&mut self, cmd: EditCommand) {
        self.redo_bytes = self.redo_bytes.saturating_add(cmd.approx_bytes());
        self.redo.push_back(cmd);
    }

    pub fn pop_redo(&mut self) -> Option<EditCommand> {
        let cmd = self.redo.pop_back()?;
        self.redo_bytes = self.redo_bytes.saturating_sub(cmd.approx_bytes());
        Some(cmd)
    }

    pub fn push_undo_from_redo(&mut self, cmd: EditCommand) {
        self.undo_bytes = self.undo_bytes.saturating_add(cmd.approx_bytes());
        self.undo.push_back(cmd);
    }

    pub fn is_dirty(&self) -> bool {
        self.saved_cursor != Some(self.undo.len())
    }

    pub fn mark_saved(&mut self) {
        self.saved_cursor = Some(self.undo.len());
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn len(&self) -> usize {
        self.undo.len()
    }

    pub fn is_empty(&self) -> bool {
        self.undo.is_empty()
    }

    pub fn undo_bytes(&self) -> usize {
        self.undo_bytes
    }

    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }
}

/// Lazy-materialized in-memory editable table for documents within the editability threshold
/// (`<= 25 MB` and `<= 50,000` rows without lossy parse flags), plus untitled CSVs.
pub struct EditableTable {
    pub path: Option<PathBuf>,
    pub expected_parent: Option<PathBuf>,
    pub delimiter: u8,
    pub has_header: bool,
    pub has_bom: bool,
    pub line_ending: LineEndingStyle,
    pub preferred_save_eol: LineEndingStyle,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub col_count: usize,
    pub file_size: u64,
    pub undo: UndoStack,
}

impl EditableTable {
    /// Materializes a [`CsvDocument`] into memory. Fails if [`CsvDocument::read_only_reason`]
    /// returns `Some(reason)`.
    pub fn from_document(doc: &CsvDocument) -> Result<Self, CsvError> {
        if let Some(reason) = doc.read_only_reason() {
            return Err(CsvError::Blocked(format!(
                "Document is read-only: {reason}."
            )));
        }

        let total = doc.data_row_count();
        let mut rows = Vec::with_capacity(total);
        const BATCH: usize = 2048;
        let mut pos = 0usize;
        while pos < total {
            let count = (total - pos).min(BATCH);
            let slice = doc
                .row_slice(pos, count)
                .map_err(|e| CsvError::Io(strip_bidi_controls(&e.to_string())))?;
            rows.extend(slice);
            pos += count;
        }

        let expected_parent = doc.path.parent().map(Path::to_path_buf);

        Ok(Self {
            path: Some(doc.path.clone()),
            expected_parent,
            delimiter: doc.delimiter,
            has_header: doc.has_header,
            has_bom: doc.diagnostics.has_bom,
            line_ending: doc.diagnostics.line_ending,
            preferred_save_eol: doc.preferred_save_eol,
            headers: doc.headers.clone(),
            rows,
            col_count: doc.col_count,
            file_size: doc.file_size,
            undo: UndoStack::default(),
        })
    }

    /// Creates a blank untitled delimited document.
    pub fn new_untitled(delimiter: u8, has_header: bool) -> Self {
        let headers = (0..DEFAULT_UNTITLED_COLS)
            .map(|i| format!("Column {}", i + 1))
            .collect();
        let rows = (0..DEFAULT_UNTITLED_ROWS)
            .map(|_| vec![String::new(); DEFAULT_UNTITLED_COLS])
            .collect();
        Self {
            path: None,
            expected_parent: None,
            delimiter,
            has_header,
            has_bom: false,
            line_ending: LineEndingStyle::Lf,
            preferred_save_eol: LineEndingStyle::Lf,
            headers,
            rows,
            col_count: DEFAULT_UNTITLED_COLS,
            file_size: 0,
            undo: UndoStack::default(),
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.undo.is_dirty()
    }

    pub fn is_untitled(&self) -> bool {
        self.path.is_none()
    }

    pub fn default_extension(&self) -> &'static str {
        match self.delimiter {
            b'\t' => "tsv",
            _ => "csv",
        }
    }

    pub fn data_row_count(&self) -> usize {
        self.rows.len()
    }

    fn sync_synthetic_headers(&mut self) {
        if !self.has_header {
            self.headers = (0..self.col_count)
                .map(|i| format!("Column {}", i + 1))
                .collect();
        }
    }

    fn ragged_row_count(&self) -> u64 {
        let expected = if self.has_header {
            self.col_count
        } else {
            self.rows.first().map_or(0, Vec::len)
        };
        self.rows.iter().filter(|r| r.len() != expected).count() as u64
    }

    fn had_bidi_controls(&self) -> bool {
        self.headers.iter().any(|h| contains_bidi_control(h))
            || self
                .rows
                .iter()
                .any(|r| r.iter().any(|c| contains_bidi_control(c)))
    }

    pub fn summary(&self) -> DocumentSummary {
        let (path_str, file_name) = match self.path.as_ref() {
            Some(p) => (
                p.to_string_lossy().into_owned(),
                p.file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("table.csv")
                    .to_string(),
            ),
            None => (
                String::new(),
                if self.delimiter == b'\t' {
                    "Untitled.tsv".to_string()
                } else {
                    "Untitled.csv".to_string()
                },
            ),
        };
        let delim_str = match self.delimiter {
            b'\t' => "\\t".to_string(),
            b => (b as char).to_string(),
        };
        let display_headers = self
            .headers
            .iter()
            .map(|h| strip_bidi_controls(h))
            .collect();
        DocumentSummary {
            display_path: strip_bidi_controls(&path_str),
            path: path_str,
            display_name: strip_bidi_controls(&file_name),
            file_name,
            file_size: self.file_size,
            delimiter: delim_str,
            delimiter_label: delimiter_label(self.delimiter).to_string(),
            has_header: self.has_header,
            headers: self.headers.clone(),
            display_headers,
            col_count: self.col_count,
            data_row_count: self.rows.len(),
            diagnostics: ParseDiagnostics {
                has_bom: self.has_bom,
                line_ending: self.line_ending,
                invalid_utf8_bytes_replaced: 0,
                unclosed_quote_recovered: false,
                ragged_row_count: self.ragged_row_count(),
                had_bidi_controls: self.had_bidi_controls(),
                column_limit_hit: false,
                field_truncated: false,
            },
            is_untitled: self.path.is_none(),
            editable: true,
            read_only_reason: None,
            dirty: self.undo.is_dirty(),
            can_undo: self.undo.can_undo(),
            can_redo: self.undo.can_redo(),
        }
    }

    pub fn row_slice(&self, start: usize, count: usize) -> Vec<Vec<String>> {
        if start >= self.rows.len() || count == 0 {
            return Vec::new();
        }
        let end = start.saturating_add(count).min(self.rows.len());
        self.rows[start..end].to_vec()
    }

    pub fn read_data_rows_by_indices(&self, indices: &[u32]) -> Vec<Vec<String>> {
        let mut out = Vec::with_capacity(indices.len());
        for &raw_idx in indices {
            if let Some(row) = self.rows.get(raw_idx as usize) {
                out.push(row.clone());
            }
        }
        out
    }

    pub fn get_data_row(&self, data_row: usize) -> Option<Vec<String>> {
        self.rows.get(data_row).cloned()
    }

    /// Updates a single cell. Returns `Ok(true)` if the value changed and was pushed to undo.
    pub fn set_cell(
        &mut self,
        row: usize,
        col: usize,
        new_value: String,
    ) -> Result<bool, CsvError> {
        if row >= self.rows.len() {
            return Err(CsvError::Blocked("Row index out of bounds.".to_string()));
        }
        if col >= self.col_count {
            return Err(CsvError::Blocked("Column index out of bounds.".to_string()));
        }
        if new_value.len() > MAX_CELL_EDIT_BYTES {
            return Err(CsvError::Blocked(format!(
                "Cell value exceeds maximum editable size ({} KB).",
                MAX_CELL_EDIT_BYTES / 1024
            )));
        }

        let target_row = &mut self.rows[row];
        let old_row_len = target_row.len();
        let old_value = target_row.get(col).cloned();
        let current_text = old_value.as_deref().unwrap_or("");
        if current_text == new_value {
            return Ok(false);
        }

        if col >= target_row.len() {
            target_row.resize(col + 1, String::new());
        }
        target_row[col] = new_value.clone();

        self.undo.push(EditCommand::SetCell {
            row,
            col,
            old_value,
            old_row_len,
            new_value,
        });
        Ok(true)
    }

    /// Inserts an empty row at `index` (clamped to `<= rows.len()`).
    pub fn insert_row(&mut self, index: usize) -> Result<usize, CsvError> {
        if self.rows.len() >= MAX_EDITABLE_ROWS {
            return Err(CsvError::Blocked(format!(
                "Cannot exceed {} editable rows.",
                MAX_EDITABLE_ROWS
            )));
        }
        let idx = index.min(self.rows.len());
        let new_row = vec![String::new(); self.col_count.max(1)];
        self.rows.insert(idx, new_row.clone());
        self.undo.push(EditCommand::InsertRow {
            index: idx,
            row: new_row,
        });
        Ok(idx)
    }

    /// Deletes the row at `index`.
    pub fn delete_row(&mut self, index: usize) -> Result<(), CsvError> {
        if index >= self.rows.len() {
            return Err(CsvError::Blocked("Row index out of bounds.".to_string()));
        }
        let removed = self.rows.remove(index);
        self.undo.push(EditCommand::DeleteRow {
            index,
            row: removed,
        });
        Ok(())
    }

    /// Inserts a new column at `index` (clamped to `<= col_count`). Leaves ragged rows shorter
    /// than `index + 1` untouched so original ragged structure is preserved.
    pub fn insert_column(&mut self, index: usize, name: Option<String>) -> Result<usize, CsvError> {
        if self.col_count >= MAX_COLUMNS {
            return Err(CsvError::Blocked(format!(
                "Cannot exceed {} columns.",
                MAX_COLUMNS
            )));
        }
        let idx = index.min(self.col_count);
        let header = match name {
            Some(n) if self.has_header => {
                if n.len() > MAX_CELL_EDIT_BYTES {
                    return Err(CsvError::Blocked(format!(
                        "Column name exceeds maximum editable size ({} KB).",
                        MAX_CELL_EDIT_BYTES / 1024
                    )));
                }
                n
            }
            _ => format!("Column {}", self.col_count + 1),
        };

        self.col_count += 1;
        if self.has_header {
            if self.headers.len() < idx {
                self.headers.resize(idx, String::new());
            }
            self.headers.insert(idx, header.clone());
        } else {
            self.sync_synthetic_headers();
        }
        for row in &mut self.rows {
            if row.len() > idx {
                row.insert(idx, String::new());
            }
        }

        self.undo
            .push(EditCommand::InsertColumn { index: idx, header });
        Ok(idx)
    }

    /// Deletes the column at `index` (refusing to remove the final remaining column).
    pub fn delete_column(&mut self, index: usize) -> Result<(), CsvError> {
        if self.col_count <= 1 {
            return Err(CsvError::Blocked(
                "Cannot delete the last remaining column.".to_string(),
            ));
        }
        if index >= self.col_count {
            return Err(CsvError::Blocked("Column index out of bounds.".to_string()));
        }
        let old_col_count = self.col_count;
        let header = if self.has_header {
            if index < self.headers.len() {
                self.headers.remove(index)
            } else {
                format!("Column {}", index + 1)
            }
        } else {
            format!("Column {}", index + 1)
        };

        let mut cells = Vec::new();
        for (row_idx, row) in self.rows.iter_mut().enumerate() {
            if row.len() > index {
                let removed = row.remove(index);
                cells.push((row_idx, removed));
            }
        }

        self.col_count -= 1;
        self.sync_synthetic_headers();

        self.undo.push(EditCommand::DeleteColumn {
            index,
            header,
            cells,
            old_col_count,
        });
        Ok(())
    }

    /// Renames a header column when `has_header` is true.
    pub fn rename_column(&mut self, index: usize, new_name: String) -> Result<bool, CsvError> {
        if !self.has_header {
            return Err(CsvError::Blocked(
                "Enable 'First Row is Header' to rename columns.".to_string(),
            ));
        }
        if index >= self.col_count {
            return Err(CsvError::Blocked("Column index out of bounds.".to_string()));
        }
        if new_name.len() > MAX_CELL_EDIT_BYTES {
            return Err(CsvError::Blocked(format!(
                "Column name exceeds maximum editable size ({} KB).",
                MAX_CELL_EDIT_BYTES / 1024
            )));
        }
        if self.headers.len() <= index {
            self.headers.resize(index + 1, String::new());
        }
        let old_name = self.headers[index].clone();
        if old_name == new_name {
            return Ok(false);
        }
        self.headers[index] = new_name.clone();
        self.undo.push(EditCommand::RenameColumn {
            index,
            old_name,
            new_name,
        });
        Ok(true)
    }

    /// Losslessly converts row 0 ↔ headers for untitled in-memory documents.
    pub fn toggle_has_header_in_memory(&mut self, new_has_header: bool) -> bool {
        if self.has_header == new_has_header {
            return false;
        }
        let prev_headers = self.headers.clone();
        let moved_row = if self.has_header && !new_has_header {
            // Headers become row 0.
            let row0 = self.headers.clone();
            self.rows.insert(0, row0.clone());
            self.has_header = false;
            self.col_count = self.col_count.max(row0.len());
            self.sync_synthetic_headers();
            Some(row0)
        } else {
            // Row 0 becomes headers (or generate defaults if empty).
            let popped = if !self.rows.is_empty() {
                Some(self.rows.remove(0))
            } else {
                None
            };
            self.has_header = true;
            if let Some(ref r) = popped {
                let mut h = r.clone();
                if h.len() < self.col_count {
                    for idx in h.len()..self.col_count {
                        h.push(format!("Column {}", idx + 1));
                    }
                }
                self.col_count = self.col_count.max(h.len());
                self.headers = h;
            } else {
                self.headers = (0..self.col_count)
                    .map(|i| format!("Column {}", i + 1))
                    .collect();
            }
            popped
        };
        self.undo.push(EditCommand::ToggleHasHeader {
            new_has_header,
            prev_headers,
            moved_row,
        });
        true
    }

    pub fn undo(&mut self) -> Option<UndoRedoOutcome> {
        let cmd = self.undo.pop_undo()?;
        let outcome = self.apply_inverse(&cmd);
        self.undo.push_redo(cmd);
        Some(outcome)
    }

    pub fn redo(&mut self) -> Option<UndoRedoOutcome> {
        let cmd = self.undo.pop_redo()?;
        let outcome = self.apply_forward(&cmd);
        self.undo.push_undo_from_redo(cmd);
        Some(outcome)
    }

    fn apply_inverse(&mut self, cmd: &EditCommand) -> UndoRedoOutcome {
        match cmd {
            EditCommand::SetCell {
                row,
                col,
                old_value,
                old_row_len,
                ..
            } => {
                if let Some(r) = self.rows.get_mut(*row) {
                    if *col < *old_row_len {
                        if r.len() <= *col {
                            r.resize(*col + 1, String::new());
                        }
                        r[*col] = old_value.clone().unwrap_or_default();
                    }
                    r.truncate(*old_row_len);
                }
                UndoRedoOutcome {
                    kind: UndoRedoKind::Cell,
                    focus_row: Some(*row),
                    focus_col: Some(*col),
                    col_shift: None,
                }
            }
            EditCommand::InsertRow { index, .. } => {
                if *index < self.rows.len() {
                    self.rows.remove(*index);
                }
                let focus_row = if self.rows.is_empty() {
                    None
                } else {
                    Some((*index).min(self.rows.len() - 1))
                };
                UndoRedoOutcome {
                    kind: UndoRedoKind::DeleteRow,
                    focus_row,
                    focus_col: None,
                    col_shift: None,
                }
            }
            EditCommand::DeleteRow { index, row } => {
                let idx = (*index).min(self.rows.len());
                self.rows.insert(idx, row.clone());
                UndoRedoOutcome {
                    kind: UndoRedoKind::InsertRow,
                    focus_row: Some(idx),
                    focus_col: None,
                    col_shift: None,
                }
            }
            EditCommand::InsertColumn { index, .. } => {
                for row in &mut self.rows {
                    if row.len() > *index {
                        row.remove(*index);
                    }
                }
                if self.has_header && *index < self.headers.len() {
                    self.headers.remove(*index);
                }
                self.col_count = self.col_count.saturating_sub(1);
                self.sync_synthetic_headers();
                let focus_col = if self.col_count == 0 {
                    None
                } else {
                    Some((*index).min(self.col_count - 1))
                };
                UndoRedoOutcome {
                    kind: UndoRedoKind::DeleteColumn,
                    focus_row: None,
                    focus_col,
                    col_shift: Some(ColumnShift::Deleted(*index)),
                }
            }
            EditCommand::DeleteColumn {
                index,
                header,
                cells,
                old_col_count,
            } => {
                self.col_count = *old_col_count;
                if self.has_header {
                    let hidx = (*index).min(self.headers.len());
                    self.headers.insert(hidx, header.clone());
                } else {
                    self.sync_synthetic_headers();
                }
                for (row_idx, val) in cells {
                    if let Some(row) = self.rows.get_mut(*row_idx) {
                        let cidx = (*index).min(row.len());
                        row.insert(cidx, val.clone());
                    }
                }
                UndoRedoOutcome {
                    kind: UndoRedoKind::InsertColumn,
                    focus_row: None,
                    focus_col: Some(*index),
                    col_shift: Some(ColumnShift::Inserted(*index)),
                }
            }
            EditCommand::RenameColumn {
                index, old_name, ..
            } => {
                if self.has_header && *index < self.headers.len() {
                    self.headers[*index] = old_name.clone();
                }
                UndoRedoOutcome {
                    kind: UndoRedoKind::RenameColumn,
                    focus_row: None,
                    focus_col: Some(*index),
                    col_shift: None,
                }
            }
            EditCommand::ToggleHasHeader {
                new_has_header,
                prev_headers,
                moved_row,
            } => {
                if *new_has_header {
                    // Undo false -> true: restore row 0 if one was popped.
                    self.has_header = false;
                    if let Some(row) = moved_row {
                        self.rows.insert(0, row.clone());
                    }
                    self.headers = prev_headers.clone();
                } else {
                    // Undo true -> false: remove inserted row 0 and restore headers.
                    self.has_header = true;
                    if !self.rows.is_empty() {
                        self.rows.remove(0);
                    }
                    self.headers = prev_headers.clone();
                }
                UndoRedoOutcome {
                    kind: UndoRedoKind::ToggleHeader,
                    focus_row: None,
                    focus_col: None,
                    col_shift: None,
                }
            }
        }
    }

    fn apply_forward(&mut self, cmd: &EditCommand) -> UndoRedoOutcome {
        match cmd {
            EditCommand::SetCell {
                row,
                col,
                new_value,
                ..
            } => {
                if let Some(r) = self.rows.get_mut(*row) {
                    if *col >= r.len() {
                        r.resize(*col + 1, String::new());
                    }
                    r[*col] = new_value.clone();
                }
                UndoRedoOutcome {
                    kind: UndoRedoKind::Cell,
                    focus_row: Some(*row),
                    focus_col: Some(*col),
                    col_shift: None,
                }
            }
            EditCommand::InsertRow { index, row } => {
                let idx = (*index).min(self.rows.len());
                self.rows.insert(idx, row.clone());
                UndoRedoOutcome {
                    kind: UndoRedoKind::InsertRow,
                    focus_row: Some(idx),
                    focus_col: None,
                    col_shift: None,
                }
            }
            EditCommand::DeleteRow { index, .. } => {
                if *index < self.rows.len() {
                    self.rows.remove(*index);
                }
                let focus_row = if self.rows.is_empty() {
                    None
                } else {
                    Some((*index).min(self.rows.len() - 1))
                };
                UndoRedoOutcome {
                    kind: UndoRedoKind::DeleteRow,
                    focus_row,
                    focus_col: None,
                    col_shift: None,
                }
            }
            EditCommand::InsertColumn { index, header } => {
                self.col_count += 1;
                if self.has_header {
                    let hidx = (*index).min(self.headers.len());
                    self.headers.insert(hidx, header.clone());
                } else {
                    self.sync_synthetic_headers();
                }
                for row in &mut self.rows {
                    if row.len() > *index {
                        row.insert(*index, String::new());
                    }
                }
                UndoRedoOutcome {
                    kind: UndoRedoKind::InsertColumn,
                    focus_row: None,
                    focus_col: Some(*index),
                    col_shift: Some(ColumnShift::Inserted(*index)),
                }
            }
            EditCommand::DeleteColumn { index, .. } => {
                for row in &mut self.rows {
                    if row.len() > *index {
                        row.remove(*index);
                    }
                }
                if self.has_header && *index < self.headers.len() {
                    self.headers.remove(*index);
                }
                self.col_count = self.col_count.saturating_sub(1);
                self.sync_synthetic_headers();
                let focus_col = if self.col_count == 0 {
                    None
                } else {
                    Some((*index).min(self.col_count - 1))
                };
                UndoRedoOutcome {
                    kind: UndoRedoKind::DeleteColumn,
                    focus_row: None,
                    focus_col,
                    col_shift: Some(ColumnShift::Deleted(*index)),
                }
            }
            EditCommand::RenameColumn {
                index, new_name, ..
            } => {
                if self.has_header && *index < self.headers.len() {
                    self.headers[*index] = new_name.clone();
                }
                UndoRedoOutcome {
                    kind: UndoRedoKind::RenameColumn,
                    focus_row: None,
                    focus_col: Some(*index),
                    col_shift: None,
                }
            }
            EditCommand::ToggleHasHeader {
                new_has_header,
                prev_headers,
                moved_row,
            } => {
                if *new_has_header {
                    self.has_header = true;
                    if moved_row.is_some() && !self.rows.is_empty() {
                        let r = self.rows.remove(0);
                        let mut h = r;
                        if h.len() < self.col_count {
                            for idx in h.len()..self.col_count {
                                h.push(format!("Column {}", idx + 1));
                            }
                        }
                        self.headers = h;
                    } else {
                        self.headers = (0..self.col_count)
                            .map(|i| format!("Column {}", i + 1))
                            .collect();
                    }
                } else {
                    self.has_header = false;
                    self.rows.insert(0, prev_headers.clone());
                    self.sync_synthetic_headers();
                }
                UndoRedoOutcome {
                    kind: UndoRedoKind::ToggleHeader,
                    focus_row: None,
                    focus_col: None,
                    col_shift: None,
                }
            }
        }
    }

    pub fn row_matches_filter(&self, data_idx: usize, params: &QueryParams) -> bool {
        if params.filter_text.is_empty() {
            return true;
        }
        let Some(fields) = self.rows.get(data_idx) else {
            return false;
        };
        let needle = if params.case_sensitive {
            params.filter_text.clone()
        } else {
            params.filter_text.to_lowercase()
        };
        let needle_ascii = needle.is_ascii();
        match params.filter_column {
            Some(col) => fields.get(col).is_some_and(|val| {
                field_matches(val, &needle, params.case_sensitive, needle_ascii)
            }),
            None => fields
                .iter()
                .any(|val| field_matches(val, &needle, params.case_sensitive, needle_ascii)),
        }
    }

    pub fn query(
        &self,
        params: &QueryParams,
        cancel_token: &AtomicU64,
        query_id: u64,
    ) -> Result<Option<Vec<u32>>, CsvError> {
        if params.is_identity() {
            return Ok(None);
        }
        let needle = if params.case_sensitive {
            params.filter_text.clone()
        } else {
            params.filter_text.to_lowercase()
        };
        let has_filter = !needle.is_empty();
        let needle_ascii = needle.is_ascii();
        let sort_col = params.sort_column.filter(|&c| c < self.col_count);

        let mut matched: Vec<u32> = Vec::new();
        let mut sort_strings: Vec<String> = Vec::new();
        let mut sort_nums: Vec<Option<f64>> = Vec::new();
        let mut all_numeric = sort_col.is_some();
        let mut saw_non_empty_sort = false;

        for (data_idx, fields) in self.rows.iter().enumerate() {
            if (data_idx & (CANCEL_CHECK_INTERVAL - 1)) == 0
                && cancel_token.load(Ordering::Relaxed) != query_id
            {
                return Err(CsvError::Cancelled);
            }
            if has_filter {
                let hit = match params.filter_column {
                    Some(col) => fields.get(col).is_some_and(|val| {
                        field_matches(val, &needle, params.case_sensitive, needle_ascii)
                    }),
                    None => fields.iter().any(|val| {
                        field_matches(val, &needle, params.case_sensitive, needle_ascii)
                    }),
                };
                if !hit {
                    continue;
                }
            }

            let Ok(idx_u32) = u32::try_from(data_idx) else {
                break;
            };
            matched.push(idx_u32);

            if let Some(sc) = sort_col {
                let cell = fields.get(sc).map(String::as_str).unwrap_or("");
                let trimmed = cell.trim();
                if trimmed.is_empty() {
                    if all_numeric {
                        sort_nums.push(None);
                    }
                    sort_strings.push(String::new());
                } else {
                    saw_non_empty_sort = true;
                    if all_numeric {
                        match parse_sort_number(trimmed) {
                            Some(n) => sort_nums.push(Some(n)),
                            None => {
                                all_numeric = false;
                                sort_nums.clear();
                            }
                        }
                    }
                    if params.case_sensitive {
                        sort_strings.push(cell.to_string());
                    } else {
                        sort_strings.push(cell.to_lowercase());
                    }
                }
            }
        }

        if sort_col.is_some() && matched.len() > 1 {
            if cancel_token.load(Ordering::Relaxed) != query_id {
                return Err(CsvError::Cancelled);
            }
            let sorted = sort_matched_indices(
                &matched,
                &sort_nums,
                &sort_strings,
                all_numeric,
                saw_non_empty_sort,
                params.sort_desc,
            );
            return Ok(Some(sorted));
        }

        Ok(Some(matched))
    }

    pub fn profile_columns(
        &self,
        cancel_token: &AtomicU64,
        profile_id: u64,
    ) -> Result<TableProfile, CsvError> {
        let profile_cols = self.col_count.min(MAX_PROFILED_COLUMNS);
        let profile_truncated = self.col_count > MAX_PROFILED_COLUMNS;
        let mut accs: Vec<ColumnProfileAcc> =
            (0..profile_cols).map(|_| ColumnProfileAcc::new()).collect();

        for (data_idx, fields) in self.rows.iter().enumerate() {
            if (data_idx & (CANCEL_CHECK_INTERVAL - 1)) == 0
                && cancel_token.load(Ordering::Relaxed) != profile_id
            {
                return Err(CsvError::Cancelled);
            }
            for (col_idx, acc) in accs.iter_mut().enumerate() {
                let raw = fields.get(col_idx).map(String::as_str).unwrap_or("");
                acc.observe(raw);
            }
        }

        let columns = accs
            .into_iter()
            .enumerate()
            .map(|(index, acc)| {
                let name = self
                    .headers
                    .get(index)
                    .map(|h| strip_bidi_controls(h))
                    .unwrap_or_else(|| format!("Column {}", index + 1));
                acc.finish(index, name)
            })
            .collect();

        Ok(TableProfile {
            row_count: self.rows.len(),
            col_count: self.col_count,
            profile_truncated,
            columns,
        })
    }

    /// Serializes the table to raw RFC-4180 bytes preserving delimiter, UTF-8 BOM, record
    /// terminator (`CRLF`/`LF`/`CR`), and exact embedded newlines inside quoted multiline cells.
    pub fn serialize_bytes(&self) -> io::Result<Vec<u8>> {
        let eol: &[u8] = match self.preferred_save_eol {
            LineEndingStyle::CrLf => b"\r\n",
            LineEndingStyle::Cr => b"\r",
            _ => b"\n",
        };
        let mut out: Vec<u8> = Vec::with_capacity(self.file_size.min(4 * 1024 * 1024) as usize);
        if self.has_bom {
            out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        }

        let mut push_row = |cells: &[String]| -> io::Result<()> {
            let line = format_delimited_row(cells, self.delimiter);
            let next_len = (out.len() as u64)
                .saturating_add(line.len() as u64)
                .saturating_add(eol.len() as u64);
            if next_len > MAX_FILE_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "File exceeds maximum supported size.",
                ));
            }
            out.extend_from_slice(line.as_bytes());
            out.extend_from_slice(eol);
            Ok(())
        };

        if self.has_header && self.col_count > 0 {
            push_row(&self.headers)?;
        }
        for row in &self.rows {
            push_row(row)?;
        }
        Ok(out)
    }

    /// Updates saved path metadata and marks the undo stack clean after a verified atomic write.
    pub fn mark_saved_at(&mut self, written_path: PathBuf, byte_len: u64) {
        self.expected_parent = written_path.parent().map(Path::to_path_buf);
        self.path = Some(written_path);
        self.file_size = byte_len;
        self.undo.mark_saved();
    }
}

/// Atomically writes serialized CSV/TSV bytes using `cael_core::storage::atomic_write_file`,
/// enforcing UNC/device/ADS/reserved-name/symlink/parent-confinement checks before writing.
pub fn save_bytes_to_target(
    bytes: &[u8],
    target: &Path,
    expected_parent: Option<&Path>,
    is_save_as: bool,
    default_ext: &str,
) -> io::Result<(PathBuf, ContentFingerprint)> {
    let resolved = if is_save_as {
        normalize_save_as_path(target, Some(default_ext), Some(&["csv", "tsv", "txt"]))?
    } else {
        target.to_path_buf()
    };
    let fp = compute_fingerprint(bytes);
    let written = atomic_write_file(&resolved, expected_parent, bytes, MAX_FILE_BYTES)?;
    Ok((written, fp))
}
