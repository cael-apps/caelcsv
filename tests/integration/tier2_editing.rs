use cael_core::util::canonical_local_path;
use caelcsv::editor::{
    cell_matches_find, parse_clipboard_grid, replace_in_cell, save_bytes_to_target, EditableTable,
    MAX_BATCH_CELLS, MAX_CELL_EDIT_BYTES,
};
use caelcsv::engine::CsvDocument;
use caelcsv::export::{export_rows_as_safe_csv, format_safe_tsv_row};
use tempfile::TempDir;

#[test]
fn test_parse_clipboard_grid_tsv_csv_multiline_and_cap() {
    // 1. Standard Excel/Sheets TSV block with trailing CRLF.
    let tsv = "a\tb\tc\r\n1\t2\t3\r\n4\t5\t6\r\n";
    let grid = parse_clipboard_grid(tsv, b',');
    assert_eq!(
        grid,
        vec![
            vec!["a", "b", "c"],
            vec!["1", "2", "3"],
            vec!["4", "5", "6"],
        ]
    );

    // 2. Quoted multiline field + doubled quotes inside TSV.
    let multi = "1\t\"line1\nline2 \"\"q\"\"\"\t3\n4\t5\t6";
    let mgrid = parse_clipboard_grid(multi, b',');
    assert_eq!(mgrid.len(), 2);
    assert_eq!(mgrid[0], vec!["1", "line1\nline2 \"q\"", "3"]);
    assert_eq!(mgrid[1], vec!["4", "5", "6"]);

    // 3. CSV block when no unquoted tabs are present.
    let csv = "x,y\n\"a,b\",c\n";
    let cgrid = parse_clipboard_grid(csv, b',');
    assert_eq!(cgrid, vec![vec!["x", "y"], vec!["a,b", "c"]]);

    // 4. Semicolon fallback delimiter.
    let semi = "x;y\n1;2";
    let sgrid = parse_clipboard_grid(semi, b';');
    assert_eq!(sgrid, vec![vec!["x", "y"], vec!["1", "2"]]);

    // 5. Internal blank lines preserved while single trailing newline is stripped.
    let blank = "a\tb\n\n1\t2\n";
    let bgrid = parse_clipboard_grid(blank, b',');
    assert_eq!(bgrid.len(), 3);
    assert_eq!(bgrid[1], vec![""]);

    // 6. Oversized paste stops at MAX_BATCH_CELLS + 1 so caller rejects cleanly.
    let big = vec!["1"; MAX_BATCH_CELLS + 50].join("\t");
    let big_grid = parse_clipboard_grid(&big, b',');
    let total_cells: usize = big_grid.iter().map(Vec::len).sum();
    assert!(total_cells > MAX_BATCH_CELLS);
}

#[test]
fn test_batch_undo_redo_ragged_rows_and_grid_expansion() {
    let mut table = EditableTable::new_untitled(b',', true);
    table.headers = vec!["a".to_string(), "b".to_string()];
    table.col_count = 2;
    table.rows = vec![
        vec!["1".to_string()], // ragged len 1
        vec!["2".to_string(), "3".to_string()],
    ];
    table.undo.mark_saved();
    assert!(!table.is_dirty());

    // Expand by 1 row and 2 columns and modify multiple cells (including on ragged row 0).
    let stats = table
        .apply_cell_batch(
            vec![
                (0, 1, "x".to_string()),
                (0, 3, "z".to_string()),
                (2, 2, "newrow".to_string()),
            ],
            1,
            2,
        )
        .unwrap();
    assert_eq!(stats.changed_cells, 3);
    assert_eq!(stats.added_rows, 1);
    assert_eq!(stats.added_cols, 2);
    assert_eq!(table.col_count, 4);
    assert_eq!(table.headers, vec!["a", "b", "Column 3", "Column 4"]);
    assert_eq!(table.rows.len(), 3);
    assert_eq!(table.rows[0], vec!["1", "x", "", "z"]);
    assert_eq!(table.rows[2], vec!["", "", "newrow", ""]);
    assert!(table.is_dirty());

    // Single undo restores exact ragged row len 1, original row count 2, original col count 2, and clean dirty state.
    assert!(table.undo().is_some());
    assert_eq!(table.col_count, 2);
    assert_eq!(table.headers, vec!["a", "b"]);
    assert_eq!(table.rows.len(), 2);
    assert_eq!(table.rows[0], vec!["1"]);
    assert_eq!(table.rows[1], vec!["2", "3"]);
    assert!(!table.is_dirty());

    // Single redo reapplies the entire batch atomically.
    assert!(table.redo().is_some());
    assert_eq!(table.col_count, 4);
    assert_eq!(table.rows.len(), 3);
    assert_eq!(table.rows[0], vec!["1", "x", "", "z"]);
    assert_eq!(table.rows[2], vec!["", "", "newrow", ""]);
    assert!(table.is_dirty());
}

#[test]
fn test_paste_formula_stats_literal_save_and_safe_export() {
    let mut table = EditableTable::new_untitled(b',', true);
    let stats = table
        .apply_cell_batch(
            vec![
                (0, 0, "=1+1".to_string()),
                (0, 1, "-42.5".to_string()),
                (1, 0, "-cmd|' /C calc'!A0".to_string()),
                (1, 1, "hello".to_string()),
            ],
            0,
            0,
        )
        .unwrap();
    assert_eq!(stats.changed_cells, 4);
    assert_eq!(stats.formula_risk_cells, 3);
    assert_eq!(stats.non_numeric_formula_cells, 2);

    // Safe TSV row neutralizes all 3 formula triggers.
    assert_eq!(
        format_safe_tsv_row(&["=1+1", "-42.5", "hello"]),
        "'=1+1\t'-42.5\thello"
    );

    let tmp = TempDir::new().unwrap();
    let canon = canonical_local_path(tmp.path()).unwrap();

    // Normal save keeps literal values.
    let raw_bytes = table.serialize_bytes().unwrap();
    let saved_path = canon.join("pasted.csv");
    save_bytes_to_target(&raw_bytes, &saved_path, Some(&canon), true, "csv").unwrap();
    let reopened = CsvDocument::open(&saved_path, None, true).unwrap();
    assert_eq!(reopened.get_data_row(0).unwrap().unwrap()[0], "=1+1");
    assert_eq!(reopened.get_data_row(0).unwrap().unwrap()[1], "-42.5");

    // Safe export neutralizes formula triggers.
    let export_path = canon.join("pasted-safe.csv");
    export_rows_as_safe_csv(
        Some(&table.headers),
        table.data_row_count(),
        |s, e| Ok(table.row_slice(s, e - s)),
        &export_path,
        Some(&canon),
        1024 * 1024,
    )
    .unwrap();
    let exp_doc = CsvDocument::open(&export_path, None, true).unwrap();
    assert_eq!(exp_doc.get_data_row(0).unwrap().unwrap()[0], "'=1+1");
    assert_eq!(exp_doc.get_data_row(0).unwrap().unwrap()[1], "'-42.5");
    assert_eq!(
        exp_doc.get_data_row(1).unwrap().unwrap()[0],
        "'-cmd|' /C calc'!A0"
    );
}

#[test]
fn test_find_and_replace_modes_unicode_case_folding_and_bounds() {
    // Basic matching & replacement modes.
    assert!(cell_matches_find("Hello World", "hello", false, false));
    assert!(!cell_matches_find("Hello World", "hello", true, false));
    assert!(!cell_matches_find("Hello World", "hello", false, true));
    assert!(cell_matches_find("Hello", "hello", false, true));

    assert_eq!(
        replace_in_cell("Foo foo FOO", "foo", "bar", false, false),
        Some("bar bar bar".to_string())
    );
    assert_eq!(
        replace_in_cell("Foo foo FOO", "foo", "bar", true, false),
        Some("Foo bar FOO".to_string())
    );
    assert_eq!(replace_in_cell("Foo foo", "foo", "bar", false, true), None);
    assert_eq!(
        replace_in_cell("FOO", "foo", "bar", false, true),
        Some("bar".to_string())
    );

    // Hostile case-expanding Unicode (Turkish 'İ' U+0130, German 'ß', CJK, emoji) — must never panic!
    // ASCII "istanbul" does not match 'İ' ("i\u{0307}"), and must not panic or mis-slice.
    assert_eq!(
        replace_in_cell("İstanbul 🚀 İZMİR", "istanbul", "Istanbul", false, false),
        None
    );
    // Case-insensitive match against Turkish 'İ' matches cleanly without panicking.
    assert_eq!(
        replace_in_cell("İstanbul 🚀 İZMİR", "İSTANBUL", "Istanbul", false, false),
        Some("Istanbul 🚀 İZMİR".to_string())
    );
    // 'İ' lowercases to 'i' + combining dot above '\u{0307}'.
    let turkish = replace_in_cell("aİb", "i\u{0307}", "X", false, false);
    assert_eq!(turkish, Some("aXb".to_string()));
    assert_eq!(
        replace_in_cell("straße 日本語 café", "CAFÉ", "tea", false, false),
        Some("straße 日本語 tea".to_string())
    );
    // Non-matching needle returns None.
    assert_eq!(replace_in_cell("İİİ", "zzz", "q", false, false), None);

    // Column-scoped Replace All is a single atomic undo entry.
    let mut table = EditableTable::new_untitled(b',', true);
    table.col_count = 2;
    table.headers = vec!["name".to_string(), "note".to_string()];
    table.rows = vec![
        vec!["alpha".to_string(), "alpha note".to_string()],
        vec!["ALPHA".to_string(), "other".to_string()],
    ];
    table.undo.mark_saved();

    let stats = table
        .replace_in_rows(&[0, 1], Some(0), "alpha", "beta", false, false)
        .unwrap();
    assert_eq!(stats.changed_cells, 2);
    assert_eq!(table.rows[0], vec!["beta", "alpha note"]);
    assert_eq!(table.rows[1], vec!["beta", "other"]);
    assert!(table.is_dirty());

    assert!(table.undo().is_some());
    assert_eq!(table.rows[0], vec!["alpha", "alpha note"]);
    assert_eq!(table.rows[1], vec!["ALPHA", "other"]);
    assert!(!table.is_dirty());

    // Oversized replacement fails closed without mutating any cell.
    let huge = "X".repeat(MAX_CELL_EDIT_BYTES + 16);
    assert!(table
        .replace_in_rows(&[0, 1], Some(0), "alpha", &huge, false, false)
        .is_err());
    assert_eq!(table.rows[0][0], "alpha");
    assert_eq!(table.rows[1][0], "ALPHA");
    assert!(!table.is_dirty());
}
