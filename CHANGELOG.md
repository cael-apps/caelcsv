# Changelog

All notable changes to CaelCSV will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.1.0] - 2026-12-25

### Added
- Initial **CaelCSV** release built on `cael-kit` `v0.2.2`: single-binary offline CSV, TSV & delimited-table viewer, filterable grid, column profiler, and formula-safe exporter for Windows (`x64`/`ARM64`) and Linux (`x64`/`ARM64`).
- Streaming RFC-4180-tolerant byte-offset CSV/TSV indexer (`MAX_FILE_BYTES = 256 MiB`) with delimiter auto-detection (`,`, `\t`, `;`, `|`, `.tsv` default), UTF-8 BOM stripping, CRLF/LF tracking, lossy invalid-UTF-8 recovery, unclosed-quote recovery, and ragged-row diagnostics.
- Background sort & filter engine (`Vec<u32>` indices, numeric-aware column sorting, global or column-scoped substring filtering, monotonic `query_id` cancellation) and bounded single-pass column profiler (inferred types, non-empty/null/capped-distinct counts, numeric min/max/mean, top-5 frequent values).
- Formula-injection neutralization (`neutralize_formula_cell`) covering `=`, `+`, `-`, `@`, and leading whitespace/control/BOM/ZWSP/fullwidth triggers, with formula-safe cell/row clipboard formatting and atomic same-directory CSV export.
- Accessible virtualized semantic `<table>` UI with sticky headers, `aria-sort` header buttons, collapsible Column Profile sidebar, selected-cell full-text inspector, CaelMark-standardized toolbar/menus (`File`, `Edit`, `View`, `Commands`, `About`), pushpin Always on Top, zoom scaling (`50%`–`250%`), theme mode cycle, standardized status bar layout, filter bar (`Ctrl+F`), Command Palette (`Ctrl+K`), Preferences (`Ctrl+,`), standardized About modal with linked `MIT License`, opt-in throttled **Check for Updates…** (in-flight guard + 5 min success / 60 s error cache + 30 s UI cooldown), opt-in RAM metrics, Forced Colors support, and zero hardcoded hex colors in `assets/app.css`.
- Integration test suite (`tests/fixtures_and_hostile.rs`) covering `large-500k.csv`, `formula-injection.csv`, `bidi-and-xss.csv`, `crlf-bom-quotes.csv`, `malformed-invalid-utf8.csv`, UNC/device/ADS rejection, atomic export confinement, CSP nonces, config clamping, and CSS token compliance.
- Tier 1 repository baseline, Linux `.desktop`/`.deb`/`.rpm` packaging metadata, GitHub Actions release workflow with SLSA attestations, icon assets, and synthetic/hostile fixture generator.
