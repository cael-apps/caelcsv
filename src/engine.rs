use cael_core::storage::{fingerprint_file, open_verified_local_file, ContentFingerprint};
use cael_core::util::{
    canonical_local_regular_file, contains_bidi_control, has_ntfs_ads_colon, strip_bidi_controls,
    LocalFileError,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

pub const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_EDITABLE_BYTES: u64 = 25 * 1024 * 1024;
pub const MAX_EDITABLE_ROWS: usize = 50_000;
pub const MAX_FIELD_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_ROW_READ_BYTES: usize = MAX_FIELD_BYTES * 8;
pub const MAX_SLICE_READ_BYTES: usize = MAX_ROW_READ_BYTES;
pub const MAX_COLUMNS: usize = 4096;
pub const MAX_PROFILED_COLUMNS: usize = 256;
pub const MAX_ROW_SLICE: usize = 500;
pub const DISTINCT_CAP: usize = 10_000;
const SCAN_BUF_SIZE: usize = 64 * 1024;
const SAMPLE_BYTES: usize = 64 * 1024;
const SAMPLE_LINES: usize = 24;
pub(crate) const CANCEL_CHECK_INTERVAL: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CsvError {
    Blocked(String),
    NotFound(String),
    TooLarge(u64),
    Cancelled,
    Io(String),
}

impl std::fmt::Display for CsvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CsvError::Blocked(msg) => write!(f, "{msg}"),
            CsvError::NotFound(msg) => write!(f, "{msg}"),
            CsvError::TooLarge(limit) => {
                write!(
                    f,
                    "File exceeds maximum supported size ({} MB).",
                    limit / (1024 * 1024)
                )
            }
            CsvError::Cancelled => write!(f, "Operation cancelled."),
            CsvError::Io(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for CsvError {}

impl From<CsvError> for io::Error {
    fn from(err: CsvError) -> Self {
        match err {
            CsvError::Blocked(m) => io::Error::new(io::ErrorKind::PermissionDenied, m),
            CsvError::NotFound(m) => io::Error::new(io::ErrorKind::NotFound, m),
            CsvError::TooLarge(_) => io::Error::new(io::ErrorKind::InvalidData, err.to_string()),
            CsvError::Cancelled => io::Error::new(io::ErrorKind::Interrupted, err.to_string()),
            CsvError::Io(m) => io::Error::other(m),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineEndingStyle {
    Lf,
    CrLf,
    Cr,
    Mixed,
    None,
}

impl LineEndingStyle {
    pub fn label(self) -> &'static str {
        match self {
            LineEndingStyle::Lf => "LF",
            LineEndingStyle::CrLf => "CRLF",
            LineEndingStyle::Cr => "CR",
            LineEndingStyle::Mixed => "Mixed",
            LineEndingStyle::None => "None",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParseDiagnostics {
    pub has_bom: bool,
    pub line_ending: LineEndingStyle,
    pub invalid_utf8_bytes_replaced: u64,
    pub unclosed_quote_recovered: bool,
    pub ragged_row_count: u64,
    pub had_bidi_controls: bool,
    pub column_limit_hit: bool,
    pub field_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocumentSummary {
    pub path: String,
    pub display_path: String,
    pub file_name: String,
    pub display_name: String,
    pub file_size: u64,
    pub delimiter: String,
    pub delimiter_label: String,
    pub has_header: bool,
    pub headers: Vec<String>,
    pub display_headers: Vec<String>,
    pub col_count: usize,
    pub data_row_count: usize,
    pub diagnostics: ParseDiagnostics,
    pub is_untitled: bool,
    pub editable: bool,
    pub read_only_reason: Option<String>,
    pub dirty: bool,
    pub can_undo: bool,
    pub can_redo: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryParams {
    pub filter_text: String,
    pub filter_column: Option<usize>,
    pub sort_column: Option<usize>,
    pub sort_desc: bool,
    pub case_sensitive: bool,
}

impl QueryParams {
    pub fn is_identity(&self) -> bool {
        self.filter_text.is_empty() && self.sort_column.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum InferredType {
    Integer,
    Float,
    Boolean,
    Text,
    Mixed,
    Empty,
}

impl InferredType {
    pub fn label(self) -> &'static str {
        match self {
            InferredType::Integer => "Integer",
            InferredType::Float => "Float",
            InferredType::Boolean => "Boolean",
            InferredType::Text => "Text",
            InferredType::Mixed => "Mixed",
            InferredType::Empty => "Empty",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ValueFrequency {
    pub value: String,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ColumnProfile {
    pub index: usize,
    pub name: String,
    pub inferred_type: InferredType,
    pub non_empty: u64,
    pub null_count: u64,
    pub distinct_count: usize,
    pub is_capped: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub mean: Option<f64>,
    pub top_values: Vec<ValueFrequency>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TableProfile {
    pub row_count: usize,
    pub col_count: usize,
    pub profile_truncated: bool,
    pub columns: Vec<ColumnProfile>,
}

/// Fast byte-offset-indexed CSV/TSV document supporting large files (500k+ rows)
/// with bounded memory and RFC-4180-tolerant hostile-input recovery.
pub struct CsvDocument {
    pub path: PathBuf,
    pub file_size: u64,
    pub data_start: u64,
    pub delimiter: u8,
    pub has_header: bool,
    pub headers: Vec<String>,
    pub col_count: usize,
    /// Byte start offset for every logical record (including row 0 header when `has_header`).
    pub row_offsets: Vec<u64>,
    pub diagnostics: ParseDiagnostics,
    pub preferred_save_eol: LineEndingStyle,
    pub initial_fingerprint: Option<ContentFingerprint>,
    reader: Mutex<std::fs::File>,
}

pub fn delimiter_label(delim: u8) -> &'static str {
    match delim {
        b',' => "Comma (,)",
        b'\t' => "Tab (\\t)",
        b';' => "Semicolon (;)",
        b'|' => "Pipe (|)",
        _ => "Custom",
    }
}

pub fn parse_delimiter_choice(raw: &str) -> Option<u8> {
    match raw {
        "," | "comma" => Some(b','),
        "\t" | "\\t" | "tab" => Some(b'\t'),
        ";" | "semicolon" => Some(b';'),
        "|" | "pipe" => Some(b'|'),
        _ => None,
    }
}

fn read_up_to<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

fn validate_and_open(path: &Path) -> Result<(PathBuf, std::fs::File, u64), CsvError> {
    if has_ntfs_ads_colon(path) {
        return Err(CsvError::Blocked(
            "NTFS alternate data stream paths are blocked.".to_string(),
        ));
    }
    let clean = canonical_local_regular_file(path).map_err(|e| match e {
        LocalFileError::UncBlocked(_) => {
            CsvError::Blocked("UNC, device, or unsafe symlink paths are blocked.".to_string())
        }
        LocalFileError::SymlinkBlocked(_) => {
            CsvError::Blocked("Refusing to open symbolic link or reparse point.".to_string())
        }
        LocalFileError::NotFound(_) => CsvError::NotFound("File not found.".to_string()),
        LocalFileError::NotAFile(_) => CsvError::Blocked("Path is not a regular file.".to_string()),
        LocalFileError::Io(m) => CsvError::Io(strip_bidi_controls(&m)),
    })?;
    let file = open_verified_local_file(&clean)
        .map_err(|e| CsvError::Io(strip_bidi_controls(&e.to_string())))?;
    let len = file
        .metadata()
        .map_err(|e| CsvError::Io(strip_bidi_controls(&e.to_string())))?
        .len();
    if len > MAX_FILE_BYTES {
        return Err(CsvError::TooLarge(MAX_FILE_BYTES));
    }
    Ok((clean, file, len))
}

/// Auto-detects delimiter among `,`, `\t`, `;`, `|` honoring `.tsv` -> `\t` default.
pub fn detect_delimiter(path: &Path, sample: &[u8]) -> u8 {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tsv"))
    {
        return b'\t';
    }
    let candidates = *b",\t;|";
    let mut best = b',';
    let mut best_score = 0i64;

    for &delim in &candidates {
        let mut counts = Vec::with_capacity(SAMPLE_LINES);
        let mut in_quotes = false;
        let mut cur_count = 0u32;
        let mut saw_content = false;
        let mut i = 0usize;
        while i < sample.len() && counts.len() < SAMPLE_LINES {
            let b = sample[i];
            if in_quotes {
                if b == b'"' {
                    if i + 1 < sample.len() && sample[i + 1] == b'"' {
                        i += 2;
                        continue;
                    }
                    in_quotes = false;
                }
                i += 1;
                continue;
            }
            if b == b'"' {
                in_quotes = true;
                saw_content = true;
            } else if b == delim {
                cur_count = cur_count.saturating_add(1);
                saw_content = true;
            } else if b == b'\n' || b == b'\r' {
                if saw_content {
                    counts.push(cur_count);
                    cur_count = 0;
                    saw_content = false;
                }
                if b == b'\r' && i + 1 < sample.len() && sample[i + 1] == b'\n' {
                    i += 1;
                }
            } else if b != b' ' {
                saw_content = true;
            }
            i += 1;
        }
        if saw_content && counts.len() < SAMPLE_LINES {
            counts.push(cur_count);
        }
        if counts.is_empty() {
            continue;
        }
        let positive_lines = counts.iter().filter(|&&c| c > 0).count();
        if positive_lines == 0 {
            continue;
        }
        let first = counts[0];
        let consistent = counts.iter().filter(|&&c| c == first && c > 0).count() as i64;
        let sum: i64 = counts.iter().map(|&c| i64::from(c)).sum();
        let variance_penalty: i64 = counts
            .iter()
            .map(|&c| (i64::from(c) - i64::from(first)).abs())
            .sum();
        let score = consistent * 100 + sum.min(200) - variance_penalty * 10;
        if score > best_score {
            best_score = score;
            best = delim;
        }
    }
    best
}

fn count_invalid_utf8_in_chunk(chunk: &[u8], carry: &mut Vec<u8>, is_eof: bool) -> (u64, bool) {
    let mut invalid = 0u64;
    let mut has_bidi = false;

    let mut combined_buf;
    let slice: &[u8] = if carry.is_empty() {
        chunk
    } else {
        combined_buf = Vec::with_capacity(carry.len() + chunk.len());
        combined_buf.extend_from_slice(carry);
        combined_buf.extend_from_slice(chunk);
        carry.clear();
        &combined_buf
    };

    let mut pos = 0usize;
    while pos < slice.len() {
        match std::str::from_utf8(&slice[pos..]) {
            Ok(valid) => {
                if !has_bidi && contains_bidi_control(valid) {
                    has_bidi = true;
                }
                break;
            }
            Err(err) => {
                let valid_up_to = err.valid_up_to();
                if valid_up_to > 0 && !has_bidi {
                    if let Ok(valid) = std::str::from_utf8(&slice[pos..pos + valid_up_to]) {
                        if contains_bidi_control(valid) {
                            has_bidi = true;
                        }
                    }
                }
                pos += valid_up_to;
                match err.error_len() {
                    Some(bad_len) => {
                        invalid += bad_len as u64;
                        pos += bad_len;
                    }
                    None => {
                        if is_eof {
                            invalid += (slice.len() - pos) as u64;
                        } else {
                            carry.extend_from_slice(&slice[pos..]);
                        }
                        break;
                    }
                }
            }
        }
    }

    (invalid, has_bidi)
}

/// Parses a single logical CSV record byte slice into UTF-8 lossy field strings.
pub fn parse_record_bytes(
    raw: &[u8],
    delimiter: u8,
    max_field_bytes: usize,
) -> (Vec<String>, bool, bool) {
    // Strip trailing line terminator outside quotes.
    let mut end = raw.len();
    if end > 0 && raw[end - 1] == b'\n' {
        end -= 1;
        if end > 0 && raw[end - 1] == b'\r' {
            end -= 1;
        }
    } else if end > 0 && raw[end - 1] == b'\r' {
        end -= 1;
    }
    let slice = &raw[..end];
    if slice.is_empty() {
        return (vec![String::new()], false, false);
    }

    let mut fields: Vec<String> = Vec::new();
    let mut field_buf: Vec<u8> = Vec::new();
    let mut in_quotes = false;
    let mut at_field_start = true;
    let mut field_truncated = false;
    let mut i = 0usize;

    while i < slice.len() {
        let b = slice[i];
        if in_quotes {
            if b == b'"' {
                if i + 1 < slice.len() && slice[i + 1] == b'"' {
                    if field_buf.len() < max_field_bytes {
                        field_buf.push(b'"');
                    } else {
                        field_truncated = true;
                    }
                    i += 2;
                    continue;
                }
                in_quotes = false;
                i += 1;
                continue;
            }
            if field_buf.len() < max_field_bytes {
                field_buf.push(b);
            } else {
                field_truncated = true;
            }
            i += 1;
            continue;
        }

        if at_field_start && b == b'"' {
            in_quotes = true;
            at_field_start = false;
            i += 1;
            continue;
        }

        if b == delimiter {
            fields.push(String::from_utf8_lossy(&field_buf).into_owned());
            field_buf.clear();
            at_field_start = true;
            if fields.len() >= MAX_COLUMNS {
                break;
            }
            i += 1;
            continue;
        }

        at_field_start = false;
        if field_buf.len() < max_field_bytes {
            field_buf.push(b);
        } else {
            field_truncated = true;
        }
        i += 1;
    }

    if fields.len() < MAX_COLUMNS {
        fields.push(String::from_utf8_lossy(&field_buf).into_owned());
    }

    (fields, in_quotes, field_truncated)
}

impl CsvDocument {
    pub fn open(
        path: &Path,
        delimiter_override: Option<u8>,
        has_header: bool,
    ) -> Result<Self, CsvError> {
        let cancel = AtomicU64::new(1);
        Self::open_cancellable(path, delimiter_override, has_header, &cancel, 1)
    }

    pub fn open_cancellable(
        path: &Path,
        delimiter_override: Option<u8>,
        has_header: bool,
        cancel_token: &AtomicU64,
        expected_id: u64,
    ) -> Result<Self, CsvError> {
        let (clean_path, mut file, file_size) = validate_and_open(path)?;

        // Read initial sample for BOM detection and delimiter sniffing.
        let sample_len = (file_size as usize).min(SAMPLE_BYTES + 3);
        let mut sample = vec![0u8; sample_len];
        let mut got = 0usize;
        while got < sample_len {
            let n = file
                .read(&mut sample[got..])
                .map_err(|e| CsvError::Io(strip_bidi_controls(&e.to_string())))?;
            if n == 0 {
                break;
            }
            got += n;
        }
        sample.truncate(got);

        let has_bom = sample.starts_with(&[0xEF, 0xBB, 0xBF]);
        let data_start: u64 = if has_bom { 3 } else { 0 };
        let sample_body = if has_bom { &sample[3..] } else { &sample[..] };
        let delimiter =
            delimiter_override.unwrap_or_else(|| detect_delimiter(&clean_path, sample_body));

        file.seek(SeekFrom::Start(data_start))
            .map_err(|e| CsvError::Io(strip_bidi_controls(&e.to_string())))?;

        let mut row_offsets: Vec<u64> = Vec::new();
        let mut buf = vec![0u8; SCAN_BUF_SIZE];
        let mut carry_utf8: Vec<u8> = Vec::with_capacity(8);

        let mut file_pos: u64 = data_start;
        let mut in_quotes = false;
        let mut at_field_start = true;
        let mut pending_cr = false;
        let mut pending_quote = false;
        let mut row_started = false;
        let mut cur_row_start: u64 = data_start;
        let mut cur_row_cols: usize = 1;
        let mut first_row_cols: Option<usize> = None;
        let mut max_cols: usize = 0;
        let mut ragged_row_count: u64 = 0;
        let mut column_limit_hit = false;

        let mut crlf_count: u64 = 0;
        let mut lf_count: u64 = 0;
        let mut cr_count: u64 = 0;
        let mut invalid_utf8_bytes_replaced: u64 = 0;
        let mut had_bidi_controls = false;
        let mut rows_since_cancel = 0usize;

        let finish_row = |offsets: &mut Vec<u64>,
                          start: u64,
                          cols: usize,
                          first_cols: &mut Option<usize>,
                          max_c: &mut usize,
                          ragged: &mut u64| {
            offsets.push(start);
            match *first_cols {
                None => *first_cols = Some(cols),
                Some(expected) if cols != expected => *ragged += 1,
                _ => {}
            }
            if cols > *max_c {
                *max_c = cols;
            }
        };

        loop {
            let n = file
                .read(&mut buf)
                .map_err(|e| CsvError::Io(strip_bidi_controls(&e.to_string())))?;
            if n == 0 {
                break;
            }
            let chunk = &buf[..n];
            let (bad_utf8, bidi) = count_invalid_utf8_in_chunk(chunk, &mut carry_utf8, false);
            invalid_utf8_bytes_replaced += bad_utf8;
            if bidi {
                had_bidi_controls = true;
            }

            for (idx, &b) in chunk.iter().enumerate() {
                let abs_pos = file_pos + idx as u64;

                if pending_cr {
                    pending_cr = false;
                    if b == b'\n' {
                        crlf_count += 1;
                        // Record already ended on `\r`; advance next row start past `\n`.
                        cur_row_start = abs_pos + 1;
                        continue;
                    }
                    cr_count += 1;
                    // Fall through to process `b` as the first byte of the new row.
                }

                if pending_quote {
                    pending_quote = false;
                    if b == b'"' {
                        // Escaped doubled quote `""` inside quoted field.
                        continue;
                    }
                    // Previous quote closed the quoted field; fall through as unquoted.
                    in_quotes = false;
                }

                if !row_started {
                    row_started = true;
                    cur_row_start = abs_pos;
                    cur_row_cols = 1;
                    at_field_start = true;
                }

                if in_quotes {
                    if b == b'"' {
                        pending_quote = true;
                    }
                    continue;
                }

                if at_field_start && b == b'"' {
                    in_quotes = true;
                    at_field_start = false;
                } else if b == delimiter {
                    if cur_row_cols < MAX_COLUMNS {
                        cur_row_cols += 1;
                    } else {
                        column_limit_hit = true;
                    }
                    at_field_start = true;
                } else if b == b'\r' {
                    finish_row(
                        &mut row_offsets,
                        cur_row_start,
                        cur_row_cols,
                        &mut first_row_cols,
                        &mut max_cols,
                        &mut ragged_row_count,
                    );
                    row_started = false;
                    at_field_start = true;
                    pending_cr = true;
                    cur_row_start = abs_pos + 1;
                    rows_since_cancel += 1;
                    if rows_since_cancel >= CANCEL_CHECK_INTERVAL {
                        rows_since_cancel = 0;
                        if cancel_token.load(Ordering::Relaxed) != expected_id {
                            return Err(CsvError::Cancelled);
                        }
                    }
                } else if b == b'\n' {
                    lf_count += 1;
                    finish_row(
                        &mut row_offsets,
                        cur_row_start,
                        cur_row_cols,
                        &mut first_row_cols,
                        &mut max_cols,
                        &mut ragged_row_count,
                    );
                    row_started = false;
                    at_field_start = true;
                    cur_row_start = abs_pos + 1;
                    rows_since_cancel += 1;
                    if rows_since_cancel >= CANCEL_CHECK_INTERVAL {
                        rows_since_cancel = 0;
                        if cancel_token.load(Ordering::Relaxed) != expected_id {
                            return Err(CsvError::Cancelled);
                        }
                    }
                } else {
                    at_field_start = false;
                }
            }

            file_pos += n as u64;
        }

        // Flush incomplete trailing UTF-8 sequence bytes at EOF.
        let (tail_bad, tail_bidi) = count_invalid_utf8_in_chunk(&[], &mut carry_utf8, true);
        invalid_utf8_bytes_replaced += tail_bad;
        if tail_bidi {
            had_bidi_controls = true;
        }

        if pending_cr {
            cr_count += 1;
        }
        let unclosed_quote_recovered = in_quotes && !pending_quote;
        if row_started {
            finish_row(
                &mut row_offsets,
                cur_row_start,
                cur_row_cols,
                &mut first_row_cols,
                &mut max_cols,
                &mut ragged_row_count,
            );
        }

        let line_ending = match (crlf_count > 0, lf_count > 0, cr_count > 0) {
            (false, false, false) => LineEndingStyle::None,
            (true, false, false) => LineEndingStyle::CrLf,
            (false, true, false) => LineEndingStyle::Lf,
            (false, false, true) => LineEndingStyle::Cr,
            _ => LineEndingStyle::Mixed,
        };
        let preferred_save_eol = match line_ending {
            LineEndingStyle::CrLf => LineEndingStyle::CrLf,
            LineEndingStyle::Mixed if crlf_count >= lf_count && crlf_count > 0 => {
                LineEndingStyle::CrLf
            }
            LineEndingStyle::Cr => LineEndingStyle::Cr,
            _ => LineEndingStyle::Lf,
        };
        let initial_fingerprint = if file_size <= MAX_EDITABLE_BYTES {
            fingerprint_file(&clean_path, MAX_EDITABLE_BYTES).ok()
        } else {
            None
        };

        let mut field_truncated = false;
        for w in row_offsets.windows(2) {
            if w[1].saturating_sub(w[0]) > MAX_ROW_READ_BYTES as u64 {
                field_truncated = true;
                break;
            }
        }
        if !field_truncated {
            if let Some(&last) = row_offsets.last() {
                if file_size.saturating_sub(last) > MAX_ROW_READ_BYTES as u64 {
                    field_truncated = true;
                }
            }
        }
        let mut headers = Vec::new();
        if !row_offsets.is_empty() {
            let start = row_offsets[0];
            let end = row_offsets.get(1).copied().unwrap_or(file_size);
            let span = end.saturating_sub(start);
            let cap = span.min(MAX_ROW_READ_BYTES as u64) as usize;
            let mut raw = vec![0u8; cap];
            file.seek(SeekFrom::Start(start))
                .map_err(|e| CsvError::Io(strip_bidi_controls(&e.to_string())))?;
            let actual = read_up_to(&mut file, &mut raw)
                .map_err(|e| CsvError::Io(strip_bidi_controls(&e.to_string())))?;
            raw.truncate(actual);
            let (parsed, _, trunc) = parse_record_bytes(&raw, delimiter, MAX_FIELD_BYTES);
            field_truncated = field_truncated || trunc || span > MAX_ROW_READ_BYTES as u64;
            if has_header {
                headers = parsed;
            }
        }

        let col_count = max_cols.max(headers.len()).min(MAX_COLUMNS);
        if has_header && headers.len() < col_count {
            for idx in headers.len()..col_count {
                headers.push(format!("Column {}", idx + 1));
            }
        } else if !has_header {
            headers = (0..col_count)
                .map(|i| format!("Column {}", i + 1))
                .collect();
        }

        let diagnostics = ParseDiagnostics {
            has_bom,
            line_ending,
            invalid_utf8_bytes_replaced,
            unclosed_quote_recovered,
            ragged_row_count,
            had_bidi_controls,
            column_limit_hit,
            field_truncated,
        };

        Ok(Self {
            path: clean_path,
            file_size,
            data_start,
            delimiter,
            has_header,
            headers,
            col_count,
            row_offsets,
            diagnostics,
            preferred_save_eol,
            initial_fingerprint,
            reader: Mutex::new(file),
        })
    }

    /// Returns `Some(reason)` when the document must stay in automatic read-only fast mode,
    /// or `None` when it is safe to materialize into an [`crate::editor::EditableTable`].
    pub fn read_only_reason(&self) -> Option<String> {
        if self.file_size > MAX_EDITABLE_BYTES {
            return Some(format!(
                "File exceeds {} MiB editing limit (read-only fast mode).",
                MAX_EDITABLE_BYTES / (1024 * 1024)
            ));
        }
        if self.data_row_count() > MAX_EDITABLE_ROWS {
            return Some(format!(
                "File exceeds {} row editing limit (read-only fast mode).",
                MAX_EDITABLE_ROWS
            ));
        }
        if self.diagnostics.field_truncated {
            return Some(
                "Oversized row or field was truncated (read-only to prevent data loss)."
                    .to_string(),
            );
        }
        if self.diagnostics.column_limit_hit {
            return Some("Column limit exceeded (read-only to prevent data loss).".to_string());
        }
        if self.diagnostics.unclosed_quote_recovered {
            return Some(
                "Unclosed quote was recovered during parse (read-only to prevent data loss)."
                    .to_string(),
            );
        }
        if self.diagnostics.invalid_utf8_bytes_replaced > 0 {
            return Some(
                "File contains invalid UTF-8 bytes (read-only to prevent data loss).".to_string(),
            );
        }
        None
    }

    pub fn data_row_count(&self) -> usize {
        if self.has_header {
            self.row_offsets.len().saturating_sub(1)
        } else {
            self.row_offsets.len()
        }
    }

    fn logical_row_index(&self, data_row: usize) -> usize {
        if self.has_header {
            data_row + 1
        } else {
            data_row
        }
    }

    fn logical_row_span(&self, logical_row: usize) -> Option<(u64, u64)> {
        let start = *self.row_offsets.get(logical_row)?;
        let end = self
            .row_offsets
            .get(logical_row + 1)
            .copied()
            .unwrap_or(self.file_size);
        Some((start, end.max(start)))
    }

    pub fn summary(&self) -> DocumentSummary {
        let path_str = self.path.to_string_lossy().into_owned();
        let file_name = self
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("table.csv")
            .to_string();
        let delim_str = match self.delimiter {
            b'\t' => "\\t".to_string(),
            b => (b as char).to_string(),
        };
        let display_headers = self
            .headers
            .iter()
            .map(|h| strip_bidi_controls(h))
            .collect();
        let read_only_reason = self.read_only_reason();
        let editable = read_only_reason.is_none();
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
            data_row_count: self.data_row_count(),
            diagnostics: self.diagnostics.clone(),
            is_untitled: false,
            editable,
            read_only_reason,
            dirty: false,
            can_undo: false,
            can_redo: false,
        }
    }

    /// Reads a contiguous window of data rows `[start, start + count)`.
    pub fn row_slice(&self, start: usize, count: usize) -> io::Result<Vec<Vec<String>>> {
        let total = self.data_row_count();
        if start >= total || count == 0 {
            return Ok(Vec::new());
        }
        let end = start.saturating_add(count).min(total);
        let first_logical = self.logical_row_index(start);
        let last_logical = self.logical_row_index(end - 1);
        let (byte_start, _) = self
            .logical_row_span(first_logical)
            .unwrap_or((self.data_start, self.data_start));
        let (_, byte_end) = self
            .logical_row_span(last_logical)
            .unwrap_or((byte_start, byte_start));
        let total_bytes_u64 = byte_end.saturating_sub(byte_start);
        if total_bytes_u64 > MAX_SLICE_READ_BYTES as u64 {
            let idxs: Vec<u32> = (start..end).filter_map(|i| u32::try_from(i).ok()).collect();
            return self.read_data_rows_by_indices(&idxs);
        }
        let total_bytes = total_bytes_u64 as usize;

        let mut chunk = vec![0u8; total_bytes];
        let actual_chunk_len = {
            let mut file = self.reader.lock().unwrap_or_else(|e| e.into_inner());
            file.seek(SeekFrom::Start(byte_start))?;
            read_up_to(&mut *file, &mut chunk)?
        };
        chunk.truncate(actual_chunk_len);

        let mut rows = Vec::with_capacity(end - start);
        for data_idx in start..end {
            let logical = self.logical_row_index(data_idx);
            let (s, e) = self
                .logical_row_span(logical)
                .unwrap_or((byte_start, byte_start));
            let rel_s = (s.saturating_sub(byte_start) as usize).min(chunk.len());
            let rel_e = (e.saturating_sub(byte_start) as usize)
                .min(chunk.len())
                .max(rel_s);
            let (fields, _, _) =
                parse_record_bytes(&chunk[rel_s..rel_e], self.delimiter, MAX_FIELD_BYTES);
            rows.push(fields);
        }
        Ok(rows)
    }

    /// Reads an arbitrary list of data row indices (e.g., from a filtered/sorted `Vec<u32>`).
    pub fn read_data_rows_by_indices(&self, indices: &[u32]) -> io::Result<Vec<Vec<String>>> {
        if indices.is_empty() {
            return Ok(Vec::new());
        }
        let total = self.data_row_count();
        let mut out = Vec::with_capacity(indices.len());
        let mut file = self.reader.lock().unwrap_or_else(|e| e.into_inner());
        let mut buf: Vec<u8> = Vec::new();

        for &raw_idx in indices {
            let data_idx = raw_idx as usize;
            if data_idx >= total {
                continue;
            }
            let logical = self.logical_row_index(data_idx);
            let Some((s, e)) = self.logical_row_span(logical) else {
                continue;
            };
            let len = e.saturating_sub(s).min(MAX_ROW_READ_BYTES as u64) as usize;
            buf.resize(len, 0);
            file.seek(SeekFrom::Start(s))?;
            let read_len = read_up_to(&mut *file, &mut buf)?;
            let (fields, _, _) =
                parse_record_bytes(&buf[..read_len], self.delimiter, MAX_FIELD_BYTES);
            out.push(fields);
        }
        Ok(out)
    }

    /// Reads a single data row by 0-based data row index.
    pub fn get_data_row(&self, data_row: usize) -> io::Result<Option<Vec<String>>> {
        if data_row >= self.data_row_count() {
            return Ok(None);
        }
        let mut rows = self.row_slice(data_row, 1)?;
        Ok(rows.pop())
    }

    /// Streams through the file once to apply filter and sort, returning matching data row indices.
    /// Returns `Ok(None)` when `params.is_identity()` (caller can serve rows directly in O(1)).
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

        let total = self.data_row_count();
        if total == 0 {
            return Ok(Some(Vec::new()));
        }

        let file = open_verified_local_file(&self.path)
            .map_err(|e| CsvError::Io(strip_bidi_controls(&e.to_string())))?;
        let mut reader = BufReader::with_capacity(SCAN_BUF_SIZE, file);
        let first_logical = self.logical_row_index(0);
        let start_off = self
            .row_offsets
            .get(first_logical)
            .copied()
            .unwrap_or(self.data_start);
        reader
            .seek(SeekFrom::Start(start_off))
            .map_err(|e| CsvError::Io(strip_bidi_controls(&e.to_string())))?;

        let mut matched: Vec<u32> = Vec::new();
        let mut sort_strings: Vec<String> = Vec::new();
        let mut sort_nums: Vec<Option<f64>> = Vec::new();
        let mut all_numeric = sort_col.is_some();
        let mut saw_non_empty_sort = false;
        let mut raw_row: Vec<u8> = Vec::new();

        for data_idx in 0..total {
            if (data_idx & (CANCEL_CHECK_INTERVAL - 1)) == 0
                && cancel_token.load(Ordering::Relaxed) != query_id
            {
                return Err(CsvError::Cancelled);
            }
            let logical = self.logical_row_index(data_idx);
            let Some((s, e)) = self.logical_row_span(logical) else {
                break;
            };
            let span = e.saturating_sub(s);
            let read_len = span.min(MAX_ROW_READ_BYTES as u64) as usize;
            raw_row.resize(read_len, 0);
            let got = match read_up_to(&mut reader, &mut raw_row) {
                Ok(n) => n,
                Err(_) => break,
            };
            if got == 0 && span > 0 {
                break;
            }
            if span > MAX_ROW_READ_BYTES as u64 && reader.seek(SeekFrom::Start(e)).is_err() {
                break;
            }
            let (fields, _, _) =
                parse_record_bytes(&raw_row[..got], self.delimiter, MAX_FIELD_BYTES);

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

    /// Computes column profiles in a single bounded streaming pass.
    pub fn profile_columns(
        &self,
        cancel_token: &AtomicU64,
        profile_id: u64,
    ) -> Result<TableProfile, CsvError> {
        let profile_cols = self.col_count.min(MAX_PROFILED_COLUMNS);
        let profile_truncated = self.col_count > MAX_PROFILED_COLUMNS;
        let mut accs: Vec<ColumnProfileAcc> =
            (0..profile_cols).map(|_| ColumnProfileAcc::new()).collect();

        let total = self.data_row_count();
        if total > 0 && profile_cols > 0 {
            let file = open_verified_local_file(&self.path)
                .map_err(|e| CsvError::Io(strip_bidi_controls(&e.to_string())))?;
            let mut reader = BufReader::with_capacity(SCAN_BUF_SIZE, file);
            let first_logical = self.logical_row_index(0);
            let start_off = self
                .row_offsets
                .get(first_logical)
                .copied()
                .unwrap_or(self.data_start);
            reader
                .seek(SeekFrom::Start(start_off))
                .map_err(|e| CsvError::Io(strip_bidi_controls(&e.to_string())))?;

            let mut raw_row: Vec<u8> = Vec::new();
            for data_idx in 0..total {
                if (data_idx & (CANCEL_CHECK_INTERVAL - 1)) == 0
                    && cancel_token.load(Ordering::Relaxed) != profile_id
                {
                    return Err(CsvError::Cancelled);
                }
                let logical = self.logical_row_index(data_idx);
                let Some((s, e)) = self.logical_row_span(logical) else {
                    break;
                };
                let span = e.saturating_sub(s);
                let read_len = span.min(MAX_ROW_READ_BYTES as u64) as usize;
                raw_row.resize(read_len, 0);
                let got = match read_up_to(&mut reader, &mut raw_row) {
                    Ok(n) => n,
                    Err(_) => break,
                };
                if got == 0 && span > 0 {
                    break;
                }
                if span > MAX_ROW_READ_BYTES as u64 && reader.seek(SeekFrom::Start(e)).is_err() {
                    break;
                }
                let (fields, _, _) =
                    parse_record_bytes(&raw_row[..got], self.delimiter, MAX_FIELD_BYTES);

                for (col_idx, acc) in accs.iter_mut().enumerate() {
                    let raw = fields.get(col_idx).map(String::as_str).unwrap_or("");
                    acc.observe(raw);
                }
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
            row_count: total,
            col_count: self.col_count,
            profile_truncated,
            columns,
        })
    }
}

pub(crate) fn sort_matched_indices(
    matched: &[u32],
    sort_nums: &[Option<f64>],
    sort_strings: &[String],
    all_numeric: bool,
    saw_non_empty_sort: bool,
    desc: bool,
) -> Vec<u32> {
    let mut order: Vec<usize> = (0..matched.len()).collect();
    if all_numeric && saw_non_empty_sort {
        order.sort_unstable_by(|&a, &b| match (sort_nums[a], sort_nums[b]) {
            (Some(na), Some(nb)) => {
                let cmp = na.total_cmp(&nb);
                if desc {
                    cmp.reverse()
                } else {
                    cmp
                }
            }
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        });
    } else {
        order.sort_unstable_by(|&a, &b| {
            let sa = sort_strings[a].as_str();
            let sb = sort_strings[b].as_str();
            match (sa.is_empty(), sb.is_empty()) {
                (false, true) => std::cmp::Ordering::Less,
                (true, false) => std::cmp::Ordering::Greater,
                (true, true) => std::cmp::Ordering::Equal,
                (false, false) => {
                    let cmp = sa.cmp(sb);
                    if desc {
                        cmp.reverse()
                    } else {
                        cmp
                    }
                }
            }
        });
    }
    order.into_iter().map(|i| matched[i]).collect()
}

pub(crate) struct ColumnProfileAcc {
    non_empty: u64,
    null_count: u64,
    int_count: u64,
    float_count: u64,
    bool_count: u64,
    text_count: u64,
    num_count: u64,
    min: f64,
    max: f64,
    mean: f64,
    freq: HashMap<String, u64>,
    capped: bool,
}

impl ColumnProfileAcc {
    pub(crate) fn new() -> Self {
        Self {
            non_empty: 0,
            null_count: 0,
            int_count: 0,
            float_count: 0,
            bool_count: 0,
            text_count: 0,
            num_count: 0,
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
            mean: 0.0,
            freq: HashMap::new(),
            capped: false,
        }
    }

    pub(crate) fn observe(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            self.null_count += 1;
            return;
        }
        self.non_empty += 1;

        if is_boolean_str(trimmed) {
            self.bool_count += 1;
        } else if trimmed.parse::<i64>().is_ok() {
            self.int_count += 1;
            if let Ok(v) = trimmed.parse::<f64>() {
                self.update_numeric(v);
            }
        } else if let Some(v) = parse_sort_number(trimmed) {
            self.float_count += 1;
            self.update_numeric(v);
        } else {
            self.text_count += 1;
        }

        if let Some(cnt) = self.freq.get_mut(raw) {
            *cnt += 1;
        } else if self.freq.len() < DISTINCT_CAP {
            self.freq.insert(raw.to_string(), 1);
        } else {
            self.capped = true;
        }
    }

    fn update_numeric(&mut self, v: f64) {
        self.num_count += 1;
        if v < self.min {
            self.min = v;
        }
        if v > self.max {
            self.max = v;
        }
        let delta = v - self.mean;
        self.mean += delta / (self.num_count as f64);
    }

    pub(crate) fn finish(self, index: usize, name: String) -> ColumnProfile {
        let inferred_type = if self.non_empty == 0 {
            InferredType::Empty
        } else if self.int_count == self.non_empty {
            InferredType::Integer
        } else if self.int_count + self.float_count == self.non_empty {
            InferredType::Float
        } else if self.bool_count == self.non_empty {
            InferredType::Boolean
        } else if self.text_count == self.non_empty {
            InferredType::Text
        } else {
            InferredType::Mixed
        };

        let mut entries: Vec<(String, u64)> = self.freq.into_iter().collect();
        entries.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let distinct_count = entries.len();
        let top_values = entries
            .into_iter()
            .take(5)
            .map(|(value, count)| ValueFrequency {
                value: strip_bidi_controls(&value),
                count,
            })
            .collect();

        let (min, max, mean) = if self.num_count > 0 {
            (Some(self.min), Some(self.max), Some(self.mean))
        } else {
            (None, None, None)
        };

        ColumnProfile {
            index,
            name,
            inferred_type,
            non_empty: self.non_empty,
            null_count: self.null_count,
            distinct_count,
            is_capped: self.capped,
            min,
            max,
            mean,
            top_values,
        }
    }
}

pub(crate) fn is_boolean_str(s: &str) -> bool {
    s.eq_ignore_ascii_case("true") || s.eq_ignore_ascii_case("false")
}

pub(crate) fn parse_sort_number(s: &str) -> Option<f64> {
    let v = s.parse::<f64>().ok()?;
    v.is_finite().then_some(v)
}

pub(crate) fn field_matches(
    haystack: &str,
    needle: &str,
    case_sensitive: bool,
    needle_ascii: bool,
) -> bool {
    if case_sensitive {
        return haystack.contains(needle);
    }
    if needle_ascii && haystack.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle.as_bytes();
        if n.len() > h.len() {
            return false;
        }
        return h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n));
    }
    haystack.to_lowercase().contains(needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_delimiter_detection_and_tsv_default() {
        assert_eq!(detect_delimiter(Path::new("a.tsv"), b"a,b\n1,2\n"), b'\t');
        assert_eq!(
            detect_delimiter(Path::new("a.csv"), b"a;b;c\n1;2;3\n4;5;6\n"),
            b';'
        );
        assert_eq!(
            detect_delimiter(Path::new("a.csv"), b"a|b|c\n1|2|3\n4|5|6\n"),
            b'|'
        );
        assert_eq!(
            detect_delimiter(Path::new("a.csv"), b"a\tb\tc\n1\t2\t3\n"),
            b'\t'
        );
        assert_eq!(
            detect_delimiter(Path::new("a.csv"), b"a,b,c\n1,2,3\n"),
            b','
        );
    }

    #[test]
    fn test_open_rejects_unc_device_and_ads() {
        assert!(matches!(
            CsvDocument::open(Path::new(r"\\server\share\a.csv"), None, true),
            Err(CsvError::Blocked(_))
        ));
        assert!(matches!(
            CsvDocument::open(Path::new(r"\\.\PhysicalDrive0"), None, true),
            Err(CsvError::Blocked(_))
        ));
        assert!(matches!(
            CsvDocument::open(Path::new("file.csv:hidden"), None, true),
            Err(CsvError::Blocked(_))
        ));
    }

    #[test]
    fn test_empty_and_headerless_and_query_sort_numeric() {
        let tmp = TempDir::new().unwrap();
        let empty = tmp.path().join("empty.csv");
        std::fs::write(&empty, b"").unwrap();
        let doc = CsvDocument::open(&empty, None, true).unwrap();
        assert_eq!(doc.data_row_count(), 0);
        assert_eq!(doc.col_count, 0);

        let nums = tmp.path().join("nums.csv");
        std::fs::write(&nums, "k,v\na,10\nb,2\nc,\nd,100\n").unwrap();
        let ndoc = CsvDocument::open(&nums, None, true).unwrap();
        let cancel = AtomicU64::new(1);
        let asc = ndoc
            .query(
                &QueryParams {
                    sort_column: Some(1),
                    sort_desc: false,
                    ..Default::default()
                },
                &cancel,
                1,
            )
            .unwrap()
            .unwrap();
        assert_eq!(asc, vec![1, 0, 3, 2]); // 2, 10, 100, ""

        let desc = ndoc
            .query(
                &QueryParams {
                    sort_column: Some(1),
                    sort_desc: true,
                    ..Default::default()
                },
                &cancel,
                1,
            )
            .unwrap()
            .unwrap();
        assert_eq!(desc, vec![3, 0, 1, 2]); // 100, 10, 2, ""

        // Stale query_id cancels promptly.
        let cancelled = ndoc.query(
            &QueryParams {
                filter_text: "a".to_string(),
                ..Default::default()
            },
            &cancel,
            99,
        );
        assert!(matches!(cancelled, Err(CsvError::Cancelled)));
    }

    #[test]
    fn test_oversized_row_capped_and_reports_truncation() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("huge_row.csv");
        let mut content = Vec::with_capacity(MAX_ROW_READ_BYTES + 256);
        content.extend_from_slice(b"id,blob\n1,");
        content.resize(content.len() + MAX_ROW_READ_BYTES + 64, b'x');
        content.extend_from_slice(b"\n2,after\n");
        std::fs::write(&path, &content).unwrap();
        drop(content);

        let doc = CsvDocument::open(&path, None, true).expect("open huge_row.csv");
        assert!(doc.diagnostics.field_truncated);
        assert_eq!(doc.data_row_count(), 2);

        let rows = doc.row_slice(0, 2).expect("row_slice must cap allocation");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0][0], "1");
        assert_eq!(rows[0][1].len(), MAX_FIELD_BYTES);
        assert_eq!(rows[1], vec!["2", "after"]);

        let cancel = AtomicU64::new(1);
        let hits = doc
            .query(
                &QueryParams {
                    filter_text: "after".to_string(),
                    ..Default::default()
                },
                &cancel,
                1,
            )
            .unwrap()
            .unwrap();
        assert_eq!(hits, vec![1]);

        let profile = doc.profile_columns(&cancel, 1).unwrap();
        assert_eq!(profile.row_count, 2);
        assert_eq!(profile.columns.len(), 2);
    }

    #[test]
    fn test_read_up_to_handles_short_chunks_without_zero_padding() {
        struct ShortReader {
            data: Vec<u8>,
            pos: usize,
        }
        impl Read for ShortReader {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.pos >= self.data.len() {
                    return Ok(0);
                }
                let take = buf.len().min(3).min(self.data.len() - self.pos);
                buf[..take].copy_from_slice(&self.data[self.pos..self.pos + take]);
                self.pos += take;
                Ok(take)
            }
        }
        let mut r = ShortReader {
            data: b"hello".to_vec(),
            pos: 0,
        };
        let mut buf = vec![0xAAu8; 16];
        let n = read_up_to(&mut r, &mut buf).unwrap();
        assert_eq!(n, 5);
        assert_eq!(&buf[..n], b"hello");
    }
}
