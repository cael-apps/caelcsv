use cael_core::storage::{compute_fingerprint, ContentFingerprint};
use cael_core::util::canonical_local_path;
use cael_core::watcher::is_self_save;
use caelcsv::editor::{
    save_bytes_to_target, EditCommand, EditableTable, UndoStack, MAX_CELL_EDIT_BYTES,
    MAX_UNDO_BYTES, MAX_UNDO_ENTRIES,
};
use caelcsv::engine::{
    CsvDocument, InferredType, LineEndingStyle, QueryParams, MAX_EDITABLE_BYTES, MAX_ROW_READ_BYTES,
};
use caelcsv::export::{
    export_rows_as_safe_csv, format_safe_csv_row, is_formula_injection_risk,
    is_non_numeric_formula_risk, neutralize_formula_cell,
};
use caelcsv::ipc::{parse_ipc_message, MAX_IPC_MESSAGE_BYTES};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use tempfile::TempDir;

fn fixture_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("generated")
        .join(rel)
}

#[test]
fn test_quoted_multiline_cells_roundtrip_lf_and_crlf() {
    let tmp = TempDir::new().unwrap();
    let canon = canonical_local_path(tmp.path()).unwrap();

    // 1. CRLF file with embedded LF inside quoted multiline cell + BOM.
    let crlf_path = canon.join("multiline_crlf.csv");
    let raw_crlf =
        b"\xEF\xBB\xBFid,note,tag\r\n1,\"alpha\nbeta\r\ngamma\",\"x \"\"y\"\"\"\r\n2,plain,ok\r\n";
    std::fs::write(&crlf_path, raw_crlf).unwrap();

    let doc = CsvDocument::open(&crlf_path, None, true).unwrap();
    assert!(doc.read_only_reason().is_none());
    let mut table = EditableTable::from_document(&doc).unwrap();
    drop(doc); // release read handle before saving on Windows

    assert!(table.has_bom);
    assert_eq!(table.preferred_save_eol, LineEndingStyle::CrLf);
    assert_eq!(table.rows[0][1], "alpha\nbeta\r\ngamma");

    // Edit row 2 and verify row 0 embedded newlines are NOT normalized on save.
    assert!(table.set_cell(1, 1, "updated\nvalue".to_string()).unwrap());
    let serialized = table.serialize_bytes().unwrap();
    assert!(serialized.starts_with(&[0xEF, 0xBB, 0xBF]));
    assert!(!serialized.starts_with(&[0xEF, 0xBB, 0xBF, 0xEF, 0xBB, 0xBF]));

    let (written, fp) = save_bytes_to_target(
        &serialized,
        &crlf_path,
        table.expected_parent.as_deref(),
        false,
        "csv",
    )
    .unwrap();
    assert_eq!(fp, compute_fingerprint(&serialized));
    assert!(is_self_save(
        Some(fp),
        compute_fingerprint(&std::fs::read(&written).unwrap())
    ));

    let expected = b"\xEF\xBB\xBFid,note,tag\r\n1,\"alpha\nbeta\r\ngamma\",\"x \"\"y\"\"\"\r\n2,\"updated\nvalue\",ok\r\n";
    assert_eq!(std::fs::read(&written).unwrap(), expected);

    // 2. LF file with embedded CRLF inside quoted multiline cell.
    let lf_path = canon.join("multiline_lf.csv");
    let raw_lf = b"id,note\n1,\"line1\r\nline2\"\n";
    std::fs::write(&lf_path, raw_lf).unwrap();
    let doc_lf = CsvDocument::open(&lf_path, None, true).unwrap();
    let mut table_lf = EditableTable::from_document(&doc_lf).unwrap();
    drop(doc_lf);
    assert!(!table_lf.has_bom);
    assert_eq!(table_lf.preferred_save_eol, LineEndingStyle::Lf);
    assert!(table_lf.set_cell(0, 0, "10".to_string()).unwrap());
    let bytes_lf = table_lf.serialize_bytes().unwrap();
    assert_eq!(bytes_lf, b"id,note\n10,\"line1\r\nline2\"\n");
}

#[test]
fn test_ragged_rows_edits_column_ops_and_exact_undo() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("ragged.csv");
    std::fs::write(&path, "a,b,c\n1,2\n3,4,5,6\n7\n").unwrap();

    let doc = CsvDocument::open(&path, None, true).unwrap();
    let mut table = EditableTable::from_document(&doc).unwrap();
    drop(doc);

    assert_eq!(table.col_count, 4);
    assert_eq!(table.rows[0].len(), 2);
    assert_eq!(table.rows[1].len(), 4);
    assert_eq!(table.rows[2].len(), 1);

    // Edit past the end of short row 0 -> pads to len 4, undo restores exact len 2.
    assert!(table.set_cell(0, 3, "new".to_string()).unwrap());
    assert_eq!(table.rows[0], vec!["1", "2", "", "new"]);
    assert!(table.undo().is_some());
    assert_eq!(table.rows[0], vec!["1", "2"]);
    assert!(!table.is_dirty());

    // Insert column at index 1 -> row 2 (len 1) stays len 1, rows 0 and 1 get "".
    assert_eq!(table.insert_column(1, Some("mid".to_string())).unwrap(), 1);
    assert_eq!(table.rows[0], vec!["1", "", "2"]);
    assert_eq!(table.rows[1], vec!["3", "", "4", "5", "6"]);
    assert_eq!(table.rows[2], vec!["7"]);

    // Undo insert column -> exact ragged rows restored.
    assert!(table.undo().is_some());
    assert_eq!(table.rows[0], vec!["1", "2"]);
    assert_eq!(table.rows[1], vec!["3", "4", "5", "6"]);
    assert_eq!(table.rows[2], vec!["7"]);
    assert!(!table.is_dirty());

    // Delete column at index 1 -> sparse undo restores only rows that had col 1.
    table.delete_column(1).unwrap();
    assert_eq!(table.rows[0], vec!["1"]);
    assert_eq!(table.rows[1], vec!["3", "5", "6"]);
    assert_eq!(table.rows[2], vec!["7"]);

    assert!(table.undo().is_some());
    assert_eq!(table.rows[0], vec!["1", "2"]);
    assert_eq!(table.rows[1], vec!["3", "4", "5", "6"]);
    assert_eq!(table.rows[2], vec!["7"]);
    assert!(!table.is_dirty());
}

#[test]
fn test_multibyte_utf8_edits_and_bidi_summary_stripping() {
    let mut table = EditableTable::new_untitled(b',', true);
    let text = "日本語テスト 🚀 café \u{202E}rtl".to_string();
    assert!(table.set_cell(0, 0, text.clone()).unwrap());
    assert!(table
        .rename_column(0, "ヘッダー\u{202E}col".to_string())
        .unwrap());

    let sum = table.summary();
    assert!(sum.diagnostics.had_bidi_controls);
    assert!(!sum.display_headers[0].contains('\u{202E}'));
    assert_eq!(sum.display_headers[0], "ヘッダーcol");

    let bytes = table.serialize_bytes().unwrap();
    let tmp = TempDir::new().unwrap();
    let target = tmp.path().join("utf8.csv");
    let (written, _) = save_bytes_to_target(&bytes, &target, None, true, "csv").unwrap();
    let reopened = CsvDocument::open(&written, None, true).unwrap();
    assert_eq!(reopened.get_data_row(0).unwrap().unwrap()[0], text);
}

#[test]
fn test_formula_trigger_edits_saved_literally_and_neutralized_on_export() {
    let mut table = EditableTable::new_untitled(b',', true);
    let payloads = [
        "=CMD('/C calc')",
        "+1+1",
        "-42.5",
        "-2+3",
        "@SUM(1,1)",
        "\t=1+1",
        "\u{FEFF}=1+1",
        "\u{200B}@EVIL()",
        "\u{FF1D}1+1",
    ];
    for (idx, p) in payloads.iter().enumerate() {
        assert!(is_formula_injection_risk(p), "missing risk flag for {p:?}");
        if *p == "-42.5" {
            assert!(!is_non_numeric_formula_risk(p));
        } else {
            assert!(
                is_non_numeric_formula_risk(p),
                "missing non-numeric flag for {p:?}"
            );
        }
        table.set_cell(idx, 0, (*p).to_string()).unwrap();
    }

    let tmp = TempDir::new().unwrap();
    let canon = canonical_local_path(tmp.path()).unwrap();

    // Normal save preserves exact literal cell values.
    let saved_path = canon.join("literal.csv");
    let bytes = table.serialize_bytes().unwrap();
    save_bytes_to_target(&bytes, &saved_path, Some(&canon), true, "csv").unwrap();
    let reopened = CsvDocument::open(&saved_path, None, true).unwrap();
    for (idx, p) in payloads.iter().enumerate() {
        assert_eq!(reopened.get_data_row(idx).unwrap().unwrap()[0], *p);
        assert!(neutralize_formula_cell(p).starts_with('\''));
        assert!(format_safe_csv_row(&[*p]).contains('\''));
    }

    // Safe export neutralizes every formula-trigger cell.
    let export_path = canon.join("safe.csv");
    let exported = export_rows_as_safe_csv(
        Some(&table.headers),
        table.data_row_count(),
        |s, e| Ok(table.row_slice(s, e - s)),
        &export_path,
        Some(&canon),
        1024 * 1024,
    )
    .unwrap();
    let exp_doc = CsvDocument::open(&exported, None, true).unwrap();
    for (idx, p) in payloads.iter().enumerate() {
        assert_eq!(
            exp_doc.get_data_row(idx).unwrap().unwrap()[0],
            format!("'{p}")
        );
    }
}

#[test]
fn test_delimiter_bom_crlf_roundtrip_save() {
    let tmp = TempDir::new().unwrap();
    let canon = canonical_local_path(tmp.path()).unwrap();

    for (ext, delim, sample, expected_delim) in [
        (
            "tsv",
            b'\t',
            b"\xEF\xBB\xBFk\tv\r\n1\t\"a\tb\"\r\n".as_slice(),
            b'\t',
        ),
        (
            "csv",
            b';',
            b"\xEF\xBB\xBFk;v\r\n1;\"a;b\"\r\n".as_slice(),
            b';',
        ),
        ("csv", b'|', b"k|v\n1|\"a|b\"\n".as_slice(), b'|'),
    ] {
        let p = canon.join(format!("rt_{}.{ext}", delim));
        std::fs::write(&p, sample).unwrap();
        let doc = CsvDocument::open(&p, None, true).unwrap();
        assert_eq!(doc.delimiter, expected_delim);
        let table = EditableTable::from_document(&doc).unwrap();
        drop(doc);
        let out = table.serialize_bytes().unwrap();
        assert_eq!(out, sample);
        save_bytes_to_target(&out, &p, table.expected_parent.as_deref(), false, ext).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), sample);
    }
}

#[test]
fn test_save_rejects_unc_device_ads_reserved_and_wrong_parent() {
    let tmp = TempDir::new().unwrap();
    let canon = canonical_local_path(tmp.path()).unwrap();
    let data = b"a,b\n1,2\n";

    assert!(
        save_bytes_to_target(data, Path::new(r"\\server\share\x.csv"), None, true, "csv").is_err()
    );
    assert!(
        save_bytes_to_target(data, Path::new(r"\\.\PhysicalDrive0"), None, false, "csv").is_err()
    );
    assert!(
        save_bytes_to_target(data, &canon.join("x.csv:ads"), Some(&canon), true, "csv").is_err()
    );
    assert!(save_bytes_to_target(data, &canon.join("CON.csv"), Some(&canon), true, "csv").is_err());
    assert!(save_bytes_to_target(data, &canon.join("bad.exe"), Some(&canon), true, "csv").is_err());
    let wrong_parent = canon.join("other");
    assert!(save_bytes_to_target(
        data,
        &canon.join("ok.csv"),
        Some(&wrong_parent),
        false,
        "csv"
    )
    .is_err());
}

#[test]
fn test_save_rejects_symlink_target() {
    let tmp = TempDir::new().unwrap();
    let canon = canonical_local_path(tmp.path()).unwrap();
    let data = b"a,b\n1,2\n";

    // Symlink target rejection (unconditional on Unix; best-effort on Windows when unprivileged).
    let real = canon.join("real.csv");
    std::fs::write(&real, data).unwrap();
    let link = canon.join("link.csv");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(save_bytes_to_target(b"a,b\n9,9\n", &link, Some(&canon), false, "csv").is_err());
    }
    #[cfg(windows)]
    {
        if std::os::windows::fs::symlink_file(&real, &link).is_ok() {
            assert!(
                save_bytes_to_target(b"a,b\n9,9\n", &link, Some(&canon), false, "csv").is_err()
            );
        }
    }
}

#[test]
fn test_undo_bounds_entries_bytes_and_saved_cursor() {
    // 1. Entry cap (200) and saved_cursor eviction.
    let mut stack = UndoStack::new_for_test_default();
    for i in 0..(MAX_UNDO_ENTRIES + 25) {
        stack.push(EditCommand::SetCell {
            row: 0,
            col: 0,
            old_value: Some(format!("old_{i}")),
            old_row_len: 1,
            new_value: format!("new_{i}"),
        });
    }
    assert_eq!(stack.len(), MAX_UNDO_ENTRIES);
    assert!(stack.is_dirty());
    // Saved cursor was evicted -> even popping all entries stays dirty.
    while stack.pop_undo().is_some() {}
    assert!(stack.is_dirty());

    // 2. Byte-budget cap (16 MiB).
    let mut big_stack = UndoStack::default();
    let chunk = "a".repeat(MAX_CELL_EDIT_BYTES);
    for i in 0..120 {
        big_stack.push(EditCommand::SetCell {
            row: 0,
            col: 0,
            old_value: Some(format!("{i}")),
            old_row_len: 1,
            new_value: chunk.clone(),
        });
    }
    assert!(big_stack.undo_bytes() <= MAX_UNDO_BYTES);
    assert!(big_stack.len() < 120);

    // 3. Single edit larger than custom stack cap clears undo and keeps dirty.
    let mut tiny = UndoStack::with_limits(10, 128);
    tiny.push(EditCommand::SetCell {
        row: 0,
        col: 0,
        old_value: Some("a".to_string()),
        old_row_len: 1,
        new_value: "b".to_string(),
    });
    assert_eq!(tiny.len(), 1);
    tiny.push(EditCommand::SetCell {
        row: 0,
        col: 0,
        old_value: Some("b".to_string()),
        old_row_len: 1,
        new_value: "z".repeat(512),
    });
    assert_eq!(tiny.len(), 0);
    assert!(tiny.is_dirty());

    // 4. Saved cursor clears dirty on undo-to-save and invalidates when branching.
    let mut branch = UndoStack::default();
    let cmd = EditCommand::SetCell {
        row: 0,
        col: 0,
        old_value: Some("0".to_string()),
        old_row_len: 1,
        new_value: "1".to_string(),
    };
    branch.push(cmd.clone());
    branch.mark_saved();
    assert!(!branch.is_dirty());
    let popped = branch.pop_undo().unwrap();
    assert!(branch.is_dirty());
    branch.push(EditCommand::SetCell {
        row: 0,
        col: 0,
        old_value: Some("0".to_string()),
        old_row_len: 1,
        new_value: "2".to_string(),
    });
    assert!(branch.is_dirty());
    branch.pop_undo();
    // Saved cursor was invalidated by branching, so even back at len 0 it remains dirty.
    assert!(branch.is_dirty());
    drop(popped);
}

#[test]
fn test_read_only_gate_enforced_for_large_truncated_and_corrupt_files() {
    // 1. > 50,000 rows (using generated 500k fixture).
    let large_path = fixture_path("large-500k.csv");
    assert!(large_path.exists());
    let large_doc = CsvDocument::open(&large_path, None, true).unwrap();
    assert!(large_doc.read_only_reason().is_some());
    assert!(!large_doc.summary().editable);
    assert!(EditableTable::from_document(&large_doc).is_err());

    // 2. Unclosed quote / invalid UTF-8 fixture.
    let bad_path = fixture_path("hostile/malformed-invalid-utf8.csv");
    let bad_doc = CsvDocument::open(&bad_path, None, true).unwrap();
    assert!(bad_doc.read_only_reason().is_some());
    assert!(EditableTable::from_document(&bad_doc).is_err());

    // 3. Truncated oversized field.
    let tmp = TempDir::new().unwrap();
    let trunc_path = tmp.path().join("trunc.csv");
    let mut buf = Vec::with_capacity(MAX_ROW_READ_BYTES + 128);
    buf.extend_from_slice(b"id,blob\n1,");
    buf.resize(buf.len() + MAX_ROW_READ_BYTES + 32, b'x');
    buf.extend_from_slice(b"\n");
    std::fs::write(&trunc_path, &buf).unwrap();
    drop(buf);
    let trunc_doc = CsvDocument::open(&trunc_path, None, true).unwrap();
    assert!(trunc_doc.diagnostics.field_truncated);
    assert!(trunc_doc.read_only_reason().is_some());
    assert!(EditableTable::from_document(&trunc_doc).is_err());

    // 4. Synthetic file_size > MAX_EDITABLE_BYTES check.
    let small_path = tmp.path().join("small.csv");
    std::fs::write(&small_path, "a,b\n1,2\n").unwrap();
    let mut synthetic = CsvDocument::open(&small_path, None, true).unwrap();
    assert!(synthetic.read_only_reason().is_none());
    synthetic.file_size = MAX_EDITABLE_BYTES + 1;
    assert!(synthetic.read_only_reason().unwrap().contains("25 MiB"));
    assert!(EditableTable::from_document(&synthetic).is_err());
}

#[test]
fn test_coherent_filter_sort_and_profile_after_edits_and_undo() {
    let mut table = EditableTable::new_untitled(b',', true);
    table.rows = vec![
        vec!["alpha".to_string(), "10".to_string()],
        vec!["beta".to_string(), "2".to_string()],
        vec!["gamma".to_string(), "30".to_string()],
    ];
    table.headers = vec!["name".to_string(), "val".to_string()];
    table.col_count = 2;

    let cancel = AtomicU64::new(1);
    // Edit val[1] from "2" to "50" -> ascending numeric sort order shifts.
    table.set_cell(1, 1, "50".to_string()).unwrap();
    let asc = table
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
    assert_eq!(asc, vec![0, 2, 1]); // 10, 30, 50

    let profile = table.profile_columns(&cancel, 1).unwrap();
    assert_eq!(profile.columns[1].inferred_type, InferredType::Integer);
    assert_eq!(profile.columns[1].max, Some(50.0));

    // Edit to text -> profiler flips to Mixed.
    table.set_cell(1, 1, "oops".to_string()).unwrap();
    let profile2 = table.profile_columns(&cancel, 1).unwrap();
    assert_eq!(profile2.columns[1].inferred_type, InferredType::Mixed);

    // Undo restores Integer max 50.
    table.undo();
    let profile3 = table.profile_columns(&cancel, 1).unwrap();
    assert_eq!(profile3.columns[1].inferred_type, InferredType::Integer);
    assert_eq!(profile3.columns[1].max, Some(50.0));

    // Untitled header toggle converts headers <-> row 0 losslessly.
    assert!(table.toggle_has_header_in_memory(false));
    assert_eq!(table.rows.len(), 4);
    assert_eq!(table.rows[0], vec!["name", "val"]);
    assert!(table.undo().is_some());
    assert!(table.has_header);
    assert_eq!(table.rows.len(), 3);
    assert_eq!(table.headers, vec!["name", "val"]);
}

#[test]
fn test_oversized_ipc_edit_cell_rejected_and_self_save_fingerprint() {
    let huge_val = "x".repeat(MAX_IPC_MESSAGE_BYTES);
    let raw = format!(
        r#"{{"action":"edit_cell","doc_version":1,"query_id":0,"view_row":0,"col":0,"value":"{huge_val}"}}"#
    );
    assert!(raw.len() > MAX_IPC_MESSAGE_BYTES);
    assert!(parse_ipc_message(&raw).is_none());

    let fp1 = ContentFingerprint {
        len: 10,
        hash1: 1,
        hash2: 2,
    };
    let fp2 = ContentFingerprint {
        len: 10,
        hash1: 1,
        hash2: 3,
    };
    assert!(is_self_save(Some(fp1), fp1));
    assert!(!is_self_save(Some(fp1), fp2));
}

trait UndoStackTestExt {
    fn new_for_test_default() -> Self;
}

impl UndoStackTestExt for UndoStack {
    fn new_for_test_default() -> Self {
        UndoStack::default()
    }
}
