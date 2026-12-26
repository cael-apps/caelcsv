# Changelog

All notable changes to CaelCSV will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- **Tier 1 spreadsheet-lite editing:** Strictly lazy in-memory `EditableTable` (`src/editor.rs`) materialized only on the first edit (or `Ctrl+N` New Empty CSV), releasing `CsvDocument`'s OS read handle immediately so Windows atomic saves avoid sharing violations.
- **Automatic read-only fast mode:** Files exceeding `25 MB` or `50,000` rows, or with truncated fields, column-limit hits, recovered unclosed quotes, or invalid UTF-8 bytes, remain read-only with a status-bar indicator and hover reason.
- **Inline grid & inspector editing:** Double-click or press `Enter`/`F2` to mount a single lazy inline editor (automatic multiline `<textarea>` when a cell contains newlines; `Tab`/`Shift+Tab` move right/left; `Esc` cancels; `Delete`/`Backspace` clears the focused cell), plus an editable Cell Inspector textarea with live formula-trigger badge and uncommitted-edit flush before Save/Undo/Redo/New.
- **Row & column operations:** Insert row above/below, delete row, insert column left/right, rename column via themed modal (zero `window.prompt`), delete column, and context menus via `CaelUI.openMenuPopover`.
- **Bounded delta Undo/Redo (`Ctrl+Z` / `Ctrl+Y` / `Ctrl+Shift+Z`):** Compact `EditCommand` deltas preserving exact ragged row lengths, capped at `200` entries and `16 MiB` with `saved_cursor` dirty tracking.
- **Lossless atomic Save / Save As (`Ctrl+S` / `Ctrl+Shift+S`):** Direct RFC-4180 byte serializer preserving original delimiter, UTF-8 BOM, record terminators (`CRLF`/`LF`/`CR`), and embedded multiline newlines, written through `cael_core::storage::atomic_write_file` and `normalize_save_as_path`.
- **File watcher, dirty indicators & unsaved-changes guards:** Window-title/status-bar/toolbar `●` dirty indicators, `AppDialogSpec::unsaved_changes` prompts on Open/Recent/ExternalOpen/New/Reload/disk-backed Delimiter or Header changes/Exit, lossless in-memory header/delimiter toggles for untitled documents, pre-armed `ContentFingerprint` self-save suppression, auto-reload for clean editable files, and non-destructive external-change conflict/missing-file banners.
- **Formula-trigger awareness & coherent query/profile updates:** Shared `is_formula_injection_risk` / `is_non_numeric_formula_risk` helpers (badge for all triggers including plain negative numbers; toast for non-numeric triggers; Safe Copy and Export Filtered CSV remain strictly neutralized). Fast in-place edits when sort/filter status is unchanged, cancellable re-query with `preserve_scroll` otherwise, spliced newly inserted rows under active filters, shifted filter/sort column indices on column insert/delete, and debounced lazy Column Profile refreshes when open.
- **ARIA `role="grid"` accessibility & IPC hardening:** Roving `tabIndex`, arrow/`Home`/`End`/`PageUp`/`PageDown` navigation, `MAX_IPC_MESSAGE_BYTES` raised to `256 KiB` with `doc_version` guards on all mutating IPCs, and single-harness integration tests (`tests/integration/editor_integration.rs` and `tests/integration/fixtures_and_hostile.rs`).

## [0.1.0] - 2026-12-25

### Added
- Initial **CaelCSV** release built on `cael-kit` `v0.2.2`: single-binary offline CSV, TSV & delimited-table viewer, filterable grid, column profiler, and formula-safe exporter for Windows (`x64`/`ARM64`) and Linux (`x64`/`ARM64`).
- Streaming RFC-4180-tolerant byte-offset CSV/TSV indexer (`MAX_FILE_BYTES = 256 MiB`) with delimiter auto-detection (`,`, `\t`, `;`, `|`, `.tsv` default), UTF-8 BOM stripping, CRLF/LF tracking, lossy invalid-UTF-8 recovery, unclosed-quote recovery, and ragged-row diagnostics.
- Background sort & filter engine (`Vec<u32>` indices, numeric-aware column sorting, global or column-scoped substring filtering, monotonic `query_id` cancellation) and bounded single-pass column profiler (inferred types, non-empty/null/capped-distinct counts, numeric min/max/mean, top-5 frequent values).
- Formula-injection neutralization (`neutralize_formula_cell`) covering `=`, `+`, `-`, `@`, and leading whitespace/control/BOM/ZWSP/fullwidth triggers, with formula-safe cell/row clipboard formatting and atomic same-directory CSV export.
- Accessible virtualized semantic `<table>` UI with sticky headers, `aria-sort` header buttons, collapsible Column Profile sidebar, selected-cell full-text inspector, CaelMark-standardized toolbar/menus (`File`, `Edit`, `View`, `Commands`, `About`), pushpin Always on Top, zoom scaling (`50%`–`250%`), theme mode cycle, standardized status bar layout, filter bar (`Ctrl+F`), Command Palette (`Ctrl+K`), Preferences (`Ctrl+,`), standardized About modal with linked `MIT License`, opt-in throttled **Check for Updates…** (in-flight guard + 5 min success / 60 s error cache + 30 s UI cooldown), opt-in RAM metrics, Forced Colors support, and zero hardcoded hex colors in `assets/app.css`.
- Integration test suite (`tests/fixtures_and_hostile.rs`) covering `large-500k.csv`, `formula-injection.csv`, `bidi-and-xss.csv`, `crlf-bom-quotes.csv`, `malformed-invalid-utf8.csv`, UNC/device/ADS rejection, atomic export confinement, CSP nonces, config clamping, and CSS token compliance.
- Tier 1 repository baseline, Linux `.desktop`/`.deb`/`.rpm` packaging metadata, GitHub Actions release workflow with SLSA attestations, icon assets, and synthetic/hostile fixture generator.
