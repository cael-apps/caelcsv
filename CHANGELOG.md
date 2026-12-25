# Changelog

All notable changes to CaelCsv will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-12-25

### Added
- Wave 1 desktop application built on `cael-kit` `v0.1.0` (`cael-core`, `cael-shell`, `cael-ui`) with `tao` 0.38 / `wry` 0.58, single-instance owner-only IPC, zero-flash themed startup, ephemeral WebView2 profile cleanup, and Win32 icon + `VERSIONINFO` embedding.
- Streaming RFC-4180-tolerant byte-offset CSV/TSV indexer (`MAX_FILE_BYTES = 256 MiB`) with delimiter auto-detection (`,`, `\t`, `;`, `|`, `.tsv` default), UTF-8 BOM stripping, CRLF/LF tracking, lossy invalid-UTF-8 recovery, unclosed-quote recovery, and ragged-row diagnostics.
- Background sort & filter engine (`Vec<u32>` indices, numeric-aware column sorting, global or column-scoped substring filtering, monotonic `query_id` cancellation) and bounded single-pass column profiler (inferred types, non-empty/null/capped-distinct counts, numeric min/max/mean, top-5 frequent values).
- Formula-injection neutralization (`neutralize_formula_cell`) covering `=`, `+`, `-`, `@`, and leading ASCII whitespace/tab/CR/LF prefixes, with formula-safe cell/row clipboard formatting and atomic same-directory CSV export (`cael_core::storage::atomic_write_text`).
- Accessible virtualized semantic `<table>` UI with sticky headers, `aria-sort` header buttons, collapsible Column Profile `<aside>`, selected-cell full-text inspector, filter bar (`Ctrl+F`), Command Palette (`Ctrl+K`), Preferences (`Ctrl+,`), opt-in RAM metrics, opt-in GitHub Releases update check, Forced Colors support, and zero hardcoded hex colors in `assets/app.css`.
- Integration test suite (`tests/fixtures_and_hostile.rs`) covering `large-500k.csv`, `formula-injection.csv`, `bidi-and-xss.csv`, `crlf-bom-quotes.csv`, `malformed-invalid-utf8.csv`, UNC/device/ADS rejection, atomic export confinement, CSP nonces, config clamping, and CSS token compliance.
- Initial Wave 0 repository baseline (`README.md`, `LICENSE`, `SECURITY.md`, `.gitignore`, `.editorconfig`, `.gitattributes`, `.cargo/config.toml.example`, `scripts/setup-local.ps1`, `.githooks/*`, `.github/dependabot.yml`, and `.github/workflows/ci.yml`), icon assets, and synthetic/hostile fixture generator.
