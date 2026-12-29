# Changelog

All notable changes to CaelCSV will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.6.0] - 2026-12-29

### Changed
- **Standardized Toolbar Layout (`cael-kit v0.10.0`):** Updated `cael-core`, `cael-shell`, and `cael-ui` to `cael-kit v0.10.0` and switched to structured `standardActions` toolbar slots (`reload`, `sidebar`, `find`) with a centered `84px` `#btn-theme` button so right-side controls stay aligned when cycling theme modes. Bumped app version to `0.6.0`.
- **Cleaner Toolbar Controls:** Removed the toolbar **Save** button (`Ctrl+S` and **File → Save** remain available) and made **Profile** and **Filter** icon-only with hover tooltips and accessible labels.
- **Automated Dependency Sync:** Added `.github/workflows/sync-cael-kit.yml` reusable dispatch workflow for future `cael-kit` releases and updated `scripts/ci/cael_ui_conformance.py` and `ui-test/run_ui_test.py` with `assert_standard_toolbar`.

## [0.5.0] - 2026-12-28

### Added
- **Configurable Light & Dark Accent Colors (`cael-kit v0.9.0`):** Updated `cael-core`, `cael-shell`, and `cael-ui` to `cael-kit v0.9.0` and added per-mode `accent_light` / `accent_dark` settings (8 WCAG 2.1 AA–tuned presets plus custom hex picker with live preview and contrast warning) in **Preferences → Appearance**, sanitized via `sanitize_accent_pref` and emitted strictly between theme CSS and `custom.css` inside `<style id="cael-theme-style">`. Bumped app version to `0.5.0`.

## [0.4.0] - 2026-12-28

### Changed
- **Standardized External Link Confirmation Dialog (Option A, `cael-kit v0.8.0`):** Updated `cael-core`, `cael-shell`, and `cael-ui` to `cael-kit v0.8.0` so external links in the About dialog show the exact BiDi-stripped destination URL with **Open in Browser**, **Copy Link** (with confirmation toast), and **Cancel**, plus URL hover tooltips on About links. Bumped app version to `0.4.0`.

## [0.3.0] - 2026-12-27

### Added
- **66-Locale Baseline (`cael-kit v0.7.0`):** Expanded built-in localization from 47 to **66 embedded locales** (**59 full base catalogs + 7 sparse regional deltas**, excluding `ru` and `he`), adding `bn`, `ur` (RTL), `fil`, `ms`, `ta`, `te`, `mr`, `gu`, `pa`, `sr`, `sl`, `lv`, `sq`, `ka`, `az`, `kk`, `is`, `eu`, and `gl`. Bumped app version to `0.3.0` and updated `cael-core`, `cael-shell`, and `cael-ui` to `cael-kit v0.7.0` (including updated CLDR plural rules, `tl` → `fil` alias, and 128 drop-in file cap).

### Fixed
- **Preferences Language Selector Sorting (`cael-kit v0.6.2`):** Bumped `cael-core`, `cael-shell`, and `cael-ui` to `cael-kit v0.6.2` so `#pref-language-select` options are sorted alphabetically after `System default` via `Intl.Collator`.

### Changed
- **UI Conformance Suite:** Updated `scripts/ci/check_locales.py`, `scripts/ci/cael_ui_conformance.py`, and `ui-test/run_ui_test.py` for 66 locales, `ur` RTL mirroring, and alphabetical Preferences category and language option ordering across `ar`, `fa`, `ur`, and `de-CH` live switches.

## [0.2.1] - 2026-12-27

### Added
- **Tier 2 Playwright UI Conformance Suite (`scripts/ci/cael_ui_conformance.py`, `examples/emit_ui_shell.rs`, `ui-test/`):** Emits the real Rust-rendered HTML shell and verifies 47 locales, RTL/LTR grid isolation, formula-neutralization warnings, column profiler `Intl.NumberFormat` stats, sort/filter smoke flows, CLDR plurals, 12 themes, Atkinson/custom font switching, BiDi-safe warnings, focus traps, `forced-colors`, and `prefers-reduced-motion` in a deduplicated Forgejo `ui` job.
- **Manual Winget Publishing Workflow (`.github/workflows/winget.yml`):** Added `workflow_dispatch`-only Winget release workflow so pushing release tags never auto-submits Winget PRs.

### Fixed
- **Modal Focus Trap (`cael-kit v0.6.1`):** Updated `cael-core`, `cael-shell`, and `cael-ui` to `cael-kit v0.6.1` so `Tab`/`Shift+Tab` stay trapped inside `#palette-modal` and modals containing `tabindex="-1"` buttons.

### Added
- **Hardened Dual-Dir Theme Drop-Ins (`cael-kit v0.6.0`):** Added shared publisher `%APPDATA%\Cael\themes\*.css` / `~/.config/cael/themes/*.css` support (app-specific overrides shared), pre-open symlink/UNC/ADS/size/UTF-8 hardening, **Open Themes Folder**, **Export Current Theme…**, **Reload Themes**, and inline BiDi-stripped theme warning diagnostics in **Preferences → Appearance**.
- **Shared Atkinson Font System (`cael-kit v0.5.0`):** Switched default UI typography to **Atkinson Hyperlegible Next** and monospace typography to **Atkinson Hyperlegible Mono** (bundled offline variable `.woff2`, SIL OFL 1.1) with OS native fallback scripts immediately behind Atkinson. Added **UI Font** and **Monospace Font** pickers (lazy OS font enumeration), **Open Fonts Folder**, **Reload Fonts**, and basename-only BiDi-stripped load warnings in **Preferences → Appearance**, backed by hardened drop-in `fonts/` folders served via opaque `/cael/user-fonts/<id>` routes (`X-Content-Type-Options: nosniff`, `Cache-Control: no-store`). Added `THIRD_PARTY_LICENSES.md` and SIL OFL 1.1 attribution in **About**.
- **47-Locale Full Pack:** Expanded built-in localization from the 5-locale seed to **47 embedded locales** (**40 full base locales + 7 sparse regional deltas**: `en-GB`, `en-CA`, `en-AU`, `es-419`, `fr-CA`, `de-CH`, `pt-PT`; explicitly excluding `ru` and `he`), including Persian (`fa`) RTL chrome mirroring, African (`sw`, `af`, `am`, `ha`, `yo`), and Asian (`ja`, `ko`, `zh-CN`, `zh-TW`, `hi`, `id`, `vi`, `th`) packs, and bumped `cael-core`, `cael-shell`, and `cael-ui` to `cael-kit` `v0.4.0`.
- Localization support powered by `cael-kit` (`cael-core::i18n` and `cael-ui` `i18n.js`, including globe icon on **Preferences → Language**), embedding gzip-compressed catalogs at build time with lazy decompression.
- **Preferences → Language** (`Ctrl+,`) with OS locale auto-detection (`language = "system"` in `config.toml`), live language switching and RTL chrome layout updates without restarting (keeping the CSV grid and raw cell inspector LTR), **Reload Locales**, **Open Locales Folder**, and clean JSON template export (`caelcsv-en-US.json` or the active locale).
- Drop-in user locale catalog loading from `%APPDATA%\Cael\CaelCSV\locales\` / `~/.config/cael/caelcsv/locales/` and the shared publisher folder `%APPDATA%\Cael\locales\` / `~/.config/cael/locales/`, with strict UTF-8, JSON, BiDi, and size/count caps (safe DOM `textContent`/`setAttribute` and HTML/JSON escaping defend at render time; `check_locales.py` rejects HTML tags in CI/tests).
- Localized CLI `--help` and `--register`/`--unregister` output (including registration errors), localized Column Profile stats, localized notice/confirmation dialogs, and localized `Default` / `High Contrast` theme names via `CaelUI.themeDisplayName` and `CaelUI.orderThemes`.
- `scripts/ci/check_locales.py` catalog validation (`--self-test` and `--strict locales`) wired into GitHub Actions and Forgejo CI.
- **Tier 2 editing (column resize, multi-cell range & paste, Find & Replace):**
  - **Drag-to-resize columns & numeric polish:** `<colgroup><col>` width state (`56px`–`720px`) with pointer-capture drag handles, double-click auto-fit over sampled rows, keyboard resize (`Alt+←`/`Alt+→`/`Alt+0`), column-menu *Reset All Column Widths*, and automatic right-alignment for inferred `Integer`/`Float` columns (with manual override).
  - **Multi-cell range selection & TSV/CSV clipboard paste:** Rectangular selection via `Shift+Click`, `Shift+Arrow`, drag, or `Ctrl+A`; `Copy Range` (formula-safe/raw TSV or safe CSV); `Delete` range clear; and quote-aware RFC-4180 `Ctrl+V` grid paste (`parse_clipboard_grid`) with automatic trailing row/column expansion, single compound `EditCommand::BatchCells` undo/redo, `MAX_BATCH_CELLS = 25,000` cap, `MAX_IPC_MESSAGE_BYTES` raised to `1 MiB`, and summary formula-trigger warnings.
  - **Find & Replace (`Ctrl+H`):** Collapsible replace row in `#find-bar` with column scoping, case-sensitive and whole-cell options, `Prev`/`Next` wrapping navigation (works even in read-only mode), single-match *Replace*, and atomic single-undo *Replace All* using UTF-8 char-boundary span mapping safe against case-expanding Unicode (`'İ'`, `'ß'`).
  - **Integration tests:** Added `tests/integration/tier2_editing.rs` covering clipboard grid parsing, batch undo/redo & ragged row restoration, paste formula stats, Unicode case-folding replace, and oversized replacement rejection.
- **Tier 1 spreadsheet-lite editing:** Strictly lazy in-memory `EditableTable` (`src/editor.rs`) materialized only on the first edit (or `Ctrl+N` New Empty CSV), releasing `CsvDocument`'s OS read handle immediately so Windows atomic saves avoid sharing violations.
- **Automatic read-only fast mode:** Files exceeding `25 MiB` or `50,000` rows, or with truncated fields, column-limit hits, recovered unclosed quotes, or invalid UTF-8 bytes, remain read-only with a CaelJSON-consistent dismissible amber banner below the toolbar plus a persistent status-bar indicator and hover reason.
- **Inline grid & inspector editing:** Double-click or press `Enter`/`F2` to mount a single lazy inline editor (automatic multiline `<textarea>` when a cell contains newlines; `Tab`/`Shift+Tab` move right/left; `Esc` cancels; `Delete`/`Backspace` clears the focused cell), plus an editable Cell Inspector textarea with live formula-trigger badge and uncommitted-edit flush before Save/Undo/Redo/New.
- **Row & column operations:** Insert row above/below, delete row, insert column left/right, rename column via themed modal (zero `window.prompt`), delete column, and context menus via `CaelUI.openMenuPopover`.
- **Bounded delta Undo/Redo (`Ctrl+Z` / `Ctrl+Y` / `Ctrl+Shift+Z`):** Compact `EditCommand` deltas preserving exact ragged row lengths, capped at `200` entries and `16 MiB` with `saved_cursor` dirty tracking.
- **Lossless atomic Save / Save As (`Ctrl+S` / `Ctrl+Shift+S`):** Direct RFC-4180 byte serializer preserving original delimiter, UTF-8 BOM, record terminators (`CRLF`/`LF`/`CR`), and embedded multiline newlines, written through `cael_core::storage::atomic_write_file` and `normalize_save_as_path`.
- **File watcher, dirty indicators & unsaved-changes guards:** Window-title/status-bar/toolbar `●` dirty indicators, `AppDialogSpec::unsaved_changes` prompts on Open/Recent/ExternalOpen/New/Reload/disk-backed Delimiter or Header changes/Exit, lossless in-memory header/delimiter toggles for untitled documents, pre-armed `ContentFingerprint` self-save suppression, auto-reload for clean editable files, and non-destructive external-change conflict/missing-file banners.
- **Formula-trigger awareness & coherent query/profile updates:** Shared `is_formula_injection_risk` / `is_non_numeric_formula_risk` helpers (badge for all triggers including plain negative numbers; toast for non-numeric triggers; Safe Copy and Export Filtered CSV remain strictly neutralized). Fast in-place edits when sort/filter status is unchanged, cancellable re-query with `preserve_scroll` otherwise, spliced newly inserted rows under active filters, shifted filter/sort column indices on column insert/delete, and debounced lazy Column Profile refreshes when open.
- **ARIA `role="grid"` accessibility & IPC hardening:** Roving `tabIndex`, arrow/`Home`/`End`/`PageUp`/`PageDown` navigation, `MAX_IPC_MESSAGE_BYTES` raised to `256 KiB` with `doc_version` guards on all mutating IPCs, and single-harness integration tests (`tests/integration/editor_integration.rs` and `tests/integration/fixtures_and_hostile.rs`).

### Changed
- Upgraded `cael-core`, `cael-shell`, and `cael-ui` dependencies to `cael-kit` `v0.3.3` (toolbar/tab bar localization, alphabetical Preferences ordering, auto-formatted plural counts, RTL popovers, `.sb-metrics` LTR isolation, globe icon on **Preferences → Language**, and localized `Default` / `High Contrast` theme names).
- Converted application chrome CSS to logical properties for RTL support while isolating CSV data grid cells, raw cell inspector text, file paths, and status-bar RAM metrics in LTR.

## [0.1.0] - 2026-12-25

### Added
- Initial **CaelCSV** release built on `cael-kit` `v0.2.2`: single-binary offline CSV, TSV & delimited-table viewer, filterable grid, column profiler, and formula-safe exporter for Windows (`x64`/`ARM64`) and Linux (`x64`/`ARM64`).
- Streaming RFC-4180-tolerant byte-offset CSV/TSV indexer (`MAX_FILE_BYTES = 256 MiB`) with delimiter auto-detection (`,`, `\t`, `;`, `|`, `.tsv` default), UTF-8 BOM stripping, CRLF/LF tracking, lossy invalid-UTF-8 recovery, unclosed-quote recovery, and ragged-row diagnostics.
- Background sort & filter engine (`Vec<u32>` indices, numeric-aware column sorting, global or column-scoped substring filtering, monotonic `query_id` cancellation) and bounded single-pass column profiler (inferred types, non-empty/null/capped-distinct counts, numeric min/max/mean, top-5 frequent values).
- Formula-injection neutralization (`neutralize_formula_cell`) covering `=`, `+`, `-`, `@`, and leading whitespace/control/BOM/ZWSP/fullwidth triggers, with formula-safe cell/row clipboard formatting and atomic same-directory CSV export.
- Accessible virtualized semantic `<table>` UI with sticky headers, `aria-sort` header buttons, collapsible Column Profile sidebar, selected-cell full-text inspector, CaelMark-standardized toolbar/menus (`File`, `Edit`, `View`, `Commands`, `About`), pushpin Always on Top, zoom scaling (`50%`–`250%`), theme mode cycle, standardized status bar layout, filter bar (`Ctrl+F`), Command Palette (`Ctrl+K`), Preferences (`Ctrl+,`), standardized About modal with linked `MIT License`, opt-in throttled **Check for Updates…** (in-flight guard + 5 min success / 60 s error cache + 30 s UI cooldown), opt-in RAM metrics, Forced Colors support, and zero hardcoded hex colors in `assets/app.css`.
- Integration test suite (`tests/fixtures_and_hostile.rs`) covering `large-500k.csv`, `formula-injection.csv`, `bidi-and-xss.csv`, `crlf-bom-quotes.csv`, `malformed-invalid-utf8.csv`, UNC/device/ADS rejection, atomic export confinement, CSP nonces, config clamping, and CSS token compliance.
- Tier 1 repository baseline, Linux `.desktop`/`.deb`/`.rpm` packaging metadata, GitHub Actions release workflow with SLSA attestations, icon assets, and synthetic/hostile fixture generator.
