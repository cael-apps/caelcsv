use crate::engine::{CsvDocument, MAX_FILE_BYTES};
use cael_core::storage::{atomic_write_text, normalize_save_as_path, LineEnding};
use std::borrow::Cow;
use std::io;
use std::path::{Path, PathBuf};

pub fn is_formula_trigger(ch: char) -> bool {
    matches!(
        ch,
        '=' | '+' | '-' | '@' | '\u{FF1D}' | '\u{FF0B}' | '\u{FF0D}' | '\u{FF20}'
    )
}

/// Returns `true` when `raw` starts with a spreadsheet formula-injection trigger
/// (`\t`, `\r`, `\n`, `=`, `+`, `-`, `@`, or fullwidth equivalents `＝`, `＋`, `－`, `＠`),
/// or when the value after stripping leading whitespace, control characters, BOM (`U+FEFF`),
/// or zero-width space (`U+200B`) starts with a formula trigger.
pub fn is_formula_injection_risk(raw: &str) -> bool {
    let first_triggers =
        raw.starts_with(['\t', '\r', '\n']) || raw.chars().next().is_some_and(is_formula_trigger);
    if first_triggers {
        return true;
    }
    let trimmed = raw.trim_start_matches(|c: char| {
        c.is_whitespace() || c.is_control() || c == '\u{FEFF}' || c == '\u{200B}'
    });
    trimmed.chars().next().is_some_and(is_formula_trigger)
}

/// Returns `true` when `raw` poses a formula-injection risk AND is not a plain finite
/// negative number literal (e.g. `-42.5`). Plain negative numbers still trigger the
/// non-blocking badge and are still neutralized on Safe Copy / Export Filtered CSV.
pub fn is_non_numeric_formula_risk(raw: &str) -> bool {
    if !is_formula_injection_risk(raw) {
        return false;
    }
    if raw.starts_with('-') && raw.trim() == raw && raw.parse::<f64>().is_ok_and(f64::is_finite) {
        return false;
    }
    true
}

/// Neutralizes spreadsheet formula-injection payloads by prefixing a leading single quote (`'`)
/// whenever [`is_formula_injection_risk`] returns `true`.
pub fn neutralize_formula_cell(raw: &str) -> Cow<'_, str> {
    if is_formula_injection_risk(raw) {
        let mut out = String::with_capacity(raw.len() + 1);
        out.push('\'');
        out.push_str(raw);
        Cow::Owned(out)
    } else {
        Cow::Borrowed(raw)
    }
}

/// Quotes a single value per RFC-4180 when it contains `delimiter`, double quote, CR, or LF.
pub fn format_delimited_field(value: &str, delimiter: u8) -> String {
    let delim_char = delimiter as char;
    if !value.contains([delim_char, '"', '\r', '\n']) {
        return value.to_string();
    }
    let mut out = String::with_capacity(value.len() + 4);
    out.push('"');
    for ch in value.chars() {
        if ch == '"' {
            out.push('"');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

/// Quotes a single value per RFC-4180 when it contains a comma, double quote, CR, or LF.
pub fn format_csv_field(value: &str) -> String {
    format_delimited_field(value, b',')
}

/// Formats a row as a raw RFC-4180 delimited line using `delimiter` (without trailing newline
/// and without formula neutralization). Used for lossless document saves and raw row copy.
pub fn format_delimited_row<S: AsRef<str>>(cells: &[S], delimiter: u8) -> String {
    let delim_char = delimiter as char;
    let mut out = String::new();
    for (idx, cell) in cells.iter().enumerate() {
        if idx > 0 {
            out.push(delim_char);
        }
        let quoted = format_delimited_field(cell.as_ref(), delimiter);
        out.push_str(&quoted);
    }
    out
}

/// Formats a single cell as formula-neutralized text (for clipboard Copy Cell Safe).
pub fn format_safe_cell(raw: &str) -> String {
    neutralize_formula_cell(raw).into_owned()
}

/// Formats a row as a formula-neutralized RFC-4180 CSV line (without trailing newline).
pub fn format_safe_csv_row<S: AsRef<str>>(cells: &[S]) -> String {
    let mut out = String::new();
    for (idx, cell) in cells.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let safe = neutralize_formula_cell(cell.as_ref());
        let quoted = format_csv_field(&safe);
        out.push_str(&quoted);
    }
    out
}

/// Formats a row as a formula-neutralized TSV line (without trailing newline).
pub fn format_safe_tsv_row<S: AsRef<str>>(cells: &[S]) -> String {
    let mut out = String::new();
    for (idx, cell) in cells.iter().enumerate() {
        if idx > 0 {
            out.push('\t');
        }
        let safe = neutralize_formula_cell(cell.as_ref());
        for ch in safe.chars() {
            match ch {
                '\t' => out.push_str("\\t"),
                '\r' => out.push_str("\\r"),
                '\n' => out.push_str("\\n"),
                _ => out.push(ch),
            }
        }
    }
    out
}

fn append_safe_csv_line(buf: &mut String, cells: &[String], max_bytes: u64) -> io::Result<()> {
    let line = format_safe_csv_row(cells);
    let needed = buf.len() as u64 + line.len() as u64 + 1;
    if needed > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Export exceeds maximum supported file size.",
        ));
    }
    buf.push_str(&line);
    buf.push('\n');
    Ok(())
}

/// Atomically exports rows fetched in batches as a formula-neutralized, RFC-4180-quoted
/// UTF-8 CSV file. Shared by both `CsvDocument` and `EditableTable`.
pub fn export_rows_as_safe_csv<F>(
    headers: Option<&[String]>,
    total_rows: usize,
    mut fetch_batch: F,
    target_path: &Path,
    expected_parent: Option<&Path>,
    max_bytes: u64,
) -> io::Result<PathBuf>
where
    F: FnMut(usize, usize) -> io::Result<Vec<Vec<String>>>,
{
    let normalized = normalize_save_as_path(target_path, Some("csv"), Some(&["csv"]))?;
    let mut output = String::with_capacity(4096);

    if let Some(hdrs) = headers {
        if !hdrs.is_empty() {
            append_safe_csv_line(&mut output, hdrs, max_bytes)?;
        }
    }

    const BATCH_SIZE: usize = 2048;
    let mut pos = 0usize;
    while pos < total_rows {
        let end = (pos + BATCH_SIZE).min(total_rows);
        let rows = fetch_batch(pos, end)?;
        for row in &rows {
            append_safe_csv_line(&mut output, row, max_bytes)?;
        }
        pos = end;
    }

    let (written, _fp) = atomic_write_text(
        &normalized,
        expected_parent,
        &output,
        LineEnding::Lf,
        false,
        max_bytes,
    )?;
    Ok(written)
}

/// Atomically exports the document (or a filtered/sorted subset via `row_indices`) as a
/// formula-neutralized, RFC-4180-quoted UTF-8 CSV file.
pub fn export_filtered_csv(
    doc: &CsvDocument,
    row_indices: Option<&[u32]>,
    target_path: &Path,
    expected_parent: Option<&Path>,
    max_bytes: u64,
) -> io::Result<PathBuf> {
    let headers = if doc.has_header && !doc.headers.is_empty() {
        Some(doc.headers.as_slice())
    } else {
        None
    };
    let total = match row_indices {
        Some(idxs) => idxs.len(),
        None => doc.data_row_count(),
    };
    export_rows_as_safe_csv(
        headers,
        total,
        |pos, end| match row_indices {
            Some(idxs) => doc.read_data_rows_by_indices(&idxs[pos..end]),
            None => doc.row_slice(pos, end - pos),
        },
        target_path,
        expected_parent,
        max_bytes,
    )
}

/// Convenience wrapper using `MAX_FILE_BYTES`.
pub fn export_filtered_csv_default(
    doc: &CsvDocument,
    row_indices: Option<&[u32]>,
    target_path: &Path,
) -> io::Result<PathBuf> {
    export_filtered_csv(doc, row_indices, target_path, None, MAX_FILE_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cael_core::util::canonical_local_path;
    use tempfile::TempDir;

    #[test]
    fn test_neutralize_formula_cell_payloads() {
        let dangerous = [
            "=1+1",
            "=CMD('/C calc')",
            "+1+1",
            "+cmd|' /C calc'!A0",
            "-2+3",
            "-1",
            "@SUM(1,1)",
            "\t=1+1",
            "\tplain",
            "\r=HYPERLINK(\"https://example.invalid\",\"click\")",
            "\rplain",
            "\n+1+1",
            "\nplain",
            "  -5",
            " \t\r\n@evil()",
            "\x0B=1+1",
            "\x0C+1+1",
            "\u{00A0}=1+1",
            "\u{FEFF}=1+1",
            "\u{200B}@SUM(1,1)",
            "\u{FEFF}\u{200B}\x0B\x0C\u{00A0}-2+3",
            "\u{FF1D}1+1",
            "\u{FF0B}cmd",
            "\u{FF0D}5",
            "\u{FF20}SUM(1,1)",
            " \u{00A0}\u{FF1D}1+1",
        ];
        for payload in dangerous {
            let neutralized = neutralize_formula_cell(payload);
            assert_eq!(
                neutralized.as_ref(),
                format!("'{payload}"),
                "payload was not neutralized: {payload:?}"
            );
        }

        let safe = ["", "hello", "12345", "3.14", "'=1+1", "'-1", "a=b", "a-b"];
        for value in safe {
            assert_eq!(neutralize_formula_cell(value), Cow::Borrowed(value));
        }
    }

    #[test]
    fn test_format_csv_field_and_rows() {
        assert_eq!(format_csv_field("plain"), "plain");
        assert_eq!(format_csv_field("a,b"), "\"a,b\"");
        assert_eq!(format_csv_field("a\"b"), "\"a\"\"b\"");
        assert_eq!(format_csv_field("line1\nline2"), "\"line1\nline2\"");

        let row = vec!["1", "=CMD('/C calc')", "a,\"b\""];
        assert_eq!(
            format_safe_csv_row(&row),
            "1,'=CMD('/C calc'),\"a,\"\"b\"\"\""
        );
    }

    #[test]
    fn test_export_rejects_unc_device_ads_and_wrong_parent() {
        let tmp = TempDir::new().unwrap();
        let canon = canonical_local_path(tmp.path()).unwrap();
        let src = canon.join("in.csv");
        std::fs::write(&src, "id,val\n1,=1+1\n2,ok\n").unwrap();
        let doc = CsvDocument::open(&src, None, true).unwrap();

        assert!(export_filtered_csv(
            &doc,
            None,
            Path::new(r"\\server\share\out.csv"),
            None,
            1024 * 1024
        )
        .is_err());
        assert!(export_filtered_csv(
            &doc,
            None,
            Path::new(r"\\.\PhysicalDrive0"),
            None,
            1024 * 1024
        )
        .is_err());
        assert!(export_filtered_csv(
            &doc,
            None,
            &canon.join("out.csv:ads"),
            Some(&canon),
            1024 * 1024
        )
        .is_err());
        assert!(export_filtered_csv(
            &doc,
            None,
            &canon.join("out.exe"),
            Some(&canon),
            1024 * 1024
        )
        .is_err());
        let wrong_parent = canon.join("other");
        assert!(export_filtered_csv(
            &doc,
            None,
            &canon.join("out.csv"),
            Some(&wrong_parent),
            1024 * 1024
        )
        .is_err());

        let out_path = canon.join("out.csv");
        let written =
            export_filtered_csv(&doc, Some(&[0]), &out_path, Some(&canon), 1024 * 1024).unwrap();
        let content = std::fs::read_to_string(&written).unwrap();
        assert_eq!(content, "id,val\n1,'=1+1\n");
    }

    #[test]
    fn test_formula_risk_helpers_and_delimited_format() {
        assert!(is_formula_injection_risk("=1+1"));
        assert!(is_formula_injection_risk("-42.5"));
        assert!(is_formula_injection_risk("  \u{200B}@SUM(1,1)"));
        assert!(is_formula_injection_risk("\u{FF1D}1+1"));
        assert!(!is_formula_injection_risk("hello"));
        assert!(!is_formula_injection_risk("42.5"));
        assert!(!is_formula_injection_risk("'=1+1"));

        // Plain negative finite numbers are flagged by badge but not toast-worthy.
        assert!(!is_non_numeric_formula_risk("-42.5"));
        assert!(!is_non_numeric_formula_risk("-100"));
        assert!(!is_non_numeric_formula_risk("-0.0"));
        assert!(is_non_numeric_formula_risk(" -42.5"));
        assert!(is_non_numeric_formula_risk("-2+3"));
        assert!(is_non_numeric_formula_risk("-cmd|' /C calc'!A0"));
        assert!(is_non_numeric_formula_risk("=1+1"));
        assert!(is_non_numeric_formula_risk("+1"));
        assert!(is_non_numeric_formula_risk("@SUM(A1)"));
        assert!(is_non_numeric_formula_risk("\tplain"));
        assert!(is_non_numeric_formula_risk("\u{FF0D}5"));

        // Delimited quoting for tab, semicolon, pipe, embedded CRLF, and quotes.
        assert_eq!(format_delimited_field("a\tb", b'\t'), "\"a\tb\"");
        assert_eq!(format_delimited_field("a,b", b'\t'), "a,b");
        assert_eq!(format_delimited_field("a;b", b';'), "\"a;b\"");
        assert_eq!(format_delimited_field("a|b", b'|'), "\"a|b\"");
        assert_eq!(
            format_delimited_field("line1\r\nline2 \"q\"", b','),
            "\"line1\r\nline2 \"\"q\"\"\""
        );
        assert_eq!(
            format_delimited_row(&["1", "a;b", "c\"d"], b';'),
            "1;\"a;b\";\"c\"\"d\""
        );
    }
}
