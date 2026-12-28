# CaelCSV

**A fast, single-binary offline CSV, TSV & delimited-table viewer, spreadsheet-lite editor, column profiler, and formula-safe exporter for Windows and Linux written in Rust.**

Open `.csv` and `.tsv` files directly from your file manager with responsive virtualized table rendering, lazy inline editing, numeric-aware sorting and filtering, column profiling, and formula-safe copy/export—without Electron or Node.js runtime overhead.

## Screenshots

| Light Mode | Dark Mode |
| --- | --- |
| ![CaelCSV Light](docs/screenshots/light.png) | ![CaelCSV Dark](docs/screenshots/dark.png) |

## Highlights

- **Single Portable Binary:** Pure Rust backend built on `cael-kit` (`cael-core`, `cael-shell`, `cael-ui`) using WebView2 on Windows and WebKitGTK 4.1 on Linux.
- **100% Offline & Zero Telemetry:** Operates entirely offline with no analytics, crash reporters, or background network requests.
- **Streaming Byte-Offset Indexer & Lazy Editing:** Opens 500,000+ row datasets smoothly in automatic read-only fast mode (`Vec<u64>` logical row offsets, background sorting/filtering with monotonic `query_id` cancellation, capped column profiling). Files `<= 25 MB` and `<= 50,000` rows (without lossy parse recovery) materialize lazily on first edit—or from scratch via **New Empty CSV** (`Ctrl+N`)—with zero overhead when viewing.
- **Spreadsheet-Lite Editing:** Inline grid cell editing (`Enter`/`F2`/double-click; automatic multiline `<textarea>` when a cell contains newlines), editable cell inspector, drag-to-resize / auto-fit columns with numeric right-alignment, multi-cell range selection & TSV/CSV copy/paste, Find & Replace (`Ctrl+H`) with column scoping, row/column insert/delete/rename, bounded delta-based Undo/Redo (`Ctrl+Z`/`Ctrl+Y`, 200 entries / 16 MiB), coherent filter/sort/profile updates, dirty indicators (`●`), unsaved-changes confirmations, and non-destructive external-change conflict banners.
- **Hostile-Input Hardened:** Gracefully recovers from ragged rows, multiline quoted fields, doubled quotes, CRLF/BOM encodings, invalid UTF-8 sequences, formula injection payloads, and Unicode BiDi spoofing.
- **Accessible & Themeable Chrome:** Built on the CaelApps 12-theme pack (WCAG 2.1 AA contrast) with hardened dual-directory drop-in `themes/*.css` support (**Open Themes Folder**, **Export Current Theme…**, **Reload Themes**), offline bundled **Atkinson Hyperlegible Next** & **Atkinson Hyperlegible Mono** variable fonts (SIL OFL 1.1) plus drop-in `fonts/`, locale-aware alphabetical **Preferences** categories & Language/Theme/Font pickers (`Intl.Collator`), semantic `role="grid"` table with roving `tabIndex` and `aria-sort` headers, keyboard-first navigation, Command Palette (`Ctrl+K`), opt-in RAM metrics, and Windows Forced Colors support.
- **Built-In Localization & RTL Support:** Powered by `cael-kit` with 66 embedded locales (59 full base locales + 7 sparse regional deltas, excluding `ru` and `he`), RTL chrome mirroring (`ar`, `fa`, `ur`), OS locale auto-detection, live language switching without restarting, and drop-in user translation catalogs.

## Security Model

CaelCSV treats every opened CSV/TSV file as untrusted input:

1. **Formula Injection Awareness & Neutralization:** Spreadsheet-active prefixes (`=`, `+`, `-`, `@`, fullwidth equivalents, and leading whitespace/control/BOM/ZWSP prefixes such as `\t=1` or `\r=HYPERLINK(...)`) are displayed as literal text, flagged with a non-blocking badge (and toast for non-numeric triggers) during editing, saved faithfully on normal Save, and strictly neutralized with a leading `'` on Safe Copy and Export Filtered CSV.
2. **Strict CSP & DOM Isolation:** Every render uses a fresh 128-bit cryptographic CSP nonce (`default-src 'none'; script-src 'nonce-<nonce>'; connect-src 'none'; frame-src 'none'; object-src 'none'`), cell text is rendered via `textContent` (never untrusted HTML), boot JSON escapes script breakouts (`</script><script>`), and Unicode BiDi control characters (`U+202E`, `U+2066`–`U+2069`) are stripped from displayed labels and diagnostics.
3. **UNC, Symlink & Device Path Blocking:** UNC network shares (`\\server\share\...`, `//server/share/...`), NTFS alternate data streams, disallowed symlinks/reparse points, and raw device paths (`\\?\GLOBALROOT\...`, `\\.\...`) are rejected before filesystem canonicalization or opening.
4. **Malformed Encoding, Size Guards & Atomic Lossless Save:** Files are bounded to 256 MB, single fields to 4 MB, and column counts to 4,096; unclosed quotes, ragged column counts, and invalid UTF-8 byte sequences are handled gracefully in automatic read-only mode with explicit status-bar warnings. Editable files preserve original delimiter, UTF-8 BOM, record terminators (`CRLF`/`LF`/`CR`), and embedded multiline newlines via atomic writes (`cael_core::storage::atomic_write_file`) with UNC, device, ADS, reserved Windows name, symlink, and parent-directory confinement.
5. **Owner-Only Single-Instance IPC:** Windows named pipes enforce `PIPE_REJECT_REMOTE_CLIENTS` and the current user's SID; Linux Unix domain sockets are placed under `$XDG_RUNTIME_DIR` with `0600` permissions.

## Installation & Usage

### Windows (`x64` / `ARM64`)

Download `caelcsv-windows-x64.exe` (or `caelcsv-windows-arm64.exe`) from [GitHub Releases](https://github.com/cael-apps/caelcsv/releases), optionally rename to `caelcsv.exe`, and launch it directly.

### Linux (`x64` / `ARM64`)

Download packages or portable archives from [GitHub Releases](https://github.com/cael-apps/caelcsv/releases):

- **Debian / Ubuntu (`.deb`):** `sudo apt install ./caelcsv-linux-x64.deb` (or `arm64`)
- **Fedora / RHEL / openSUSE (`.rpm`):** `sudo dnf install ./caelcsv-linux-x64.rpm` (or `arm64`)
- **Portable archive (`.tar.gz`):** Ensure GTK 3, WebKitGTK 4.1, and Fontconfig are installed (`sudo apt install libgtk-3-0 libwebkit2gtk-4.1-0 fontconfig`), extract `caelcsv-linux-x64.tar.gz` (or `caelcsv-linux-arm64.tar.gz`), and run `caelcsv`.

### Winget (Windows, planned)

```powershell
winget install Cael.CaelCSV
```

### CLI Options

```powershell
caelcsv [OPTIONS] [FILE]
```

- `-h`, `--help` — Show help message and exit
- `-V`, `--version` — Show version and exit
- `--new-window` — Launch a new window instead of reusing an existing instance
- `--register` / `--unregister` — Register or remove per-user `.csv` and `.tsv` file associations

### Localization

CaelCSV embeds **66 built-in locales** (**59 full base locales + 7 sparse regional deltas**, explicitly excluding `ru` and `he`), keeping the CSV grid and raw cell inspector LTR even under RTL (`ar`, `fa`, `ur`):

- **Americas & English:** `en-US` (base), `en-GB` (delta → `en-US`), `en-CA` (delta → `en-US`), `en-AU` (delta → `en-GB`), `es-ES`, `es-419` (delta → `es-ES`), `fr-FR`, `fr-CA` (delta → `fr-FR`), `de-DE`, `de-CH` (delta → `de-DE`), `pt-BR`, `pt-PT` (delta → `pt-BR`), `ht`
- **Europe:** `uk`, `pl`, `nl`, `it`, `fi`, `sv`, `nb`, `da`, `cs`, `tr`, `el`, `hu`, `ro`, `ca`, `sk`, `bg`, `hr`, `sr`, `sl`, `lt`, `lv`, `et`, `sq`, `is`, `eu`, `gl`
- **Middle East & Caucasus (RTL noted):** `ar` (RTL), `fa` (RTL), `ka`, `az`
- **Africa:** `sw`, `af`, `am`, `ha`, `yo`
- **Asia (RTL noted):** `ja`, `ko`, `zh-CN`, `zh-TW`, `hi`, `bn`, `ur` (RTL), `ta`, `te`, `mr`, `gu`, `pa`, `kk`, `id`, `ms`, `fil`, `vi`, `th`

Open **Preferences → Language** (`Ctrl+,`; **Preferences** sidebar categories and Language/Color Theme/Font pickers are sorted alphabetically for the active locale via `Intl.Collator`) to switch languages live without restarting (or leave **System Default** active to follow your OS locale), inspect any catalog load warnings, reload drop-in files, open your locales folder, or export a JSON template (`caelcsv-en-US.json` or the active locale).

Place custom `<tag>.json` catalogs (named by canonical BCP 47 tag, e.g. `fr.json`) in either drop-in folder:

- **App-specific:** `%APPDATA%\Cael\CaelCSV\locales\` (Windows) / `~/.config/cael/caelcsv/locales/` (Linux)
- **Shared publisher (all CaelApps):** `%APPDATA%\Cael\locales\` (Windows) / `~/.config/cael/locales/` (Linux)

All non-English built-in catalogs were initially AI-translated — native-speaker corrections are welcome via issues, pull requests, or local drop-in overrides; see [`locales/README.md`](locales/README.md).

### Data Locations

- Settings & recent files: `%APPDATA%\Cael\CaelCSV\config.toml` (Windows) / `~/.config/cael/caelcsv/config.toml` (Linux)
- Custom themes & CSS overrides: `%APPDATA%\Cael\CaelCSV\themes\*.css`, shared `%APPDATA%\Cael\themes\*.css`, and `custom.css` (Windows) / `~/.config/cael/caelcsv/themes/*.css`, shared `~/.config/cael/themes/*.css`, and `custom.css` (Linux)
- Drop-in custom fonts (`.woff2`, `.ttf`, `.otf`): `%APPDATA%\Cael\CaelCSV\fonts\` and shared `%APPDATA%\Cael\fonts\` (Windows) / `~/.config/cael/caelcsv/fonts/` and shared `~/.config/cael/fonts/` (Linux)
- Drop-in locale catalogs: `%APPDATA%\Cael\CaelCSV\locales\*.json` and shared `%APPDATA%\Cael\locales\*.json` (Windows) / `~/.config/cael/caelcsv/locales/*.json` and shared `~/.config/cael/locales/*.json` (Linux)
- WebView profile cache: `%LOCALAPPDATA%\Cael\CaelCSV\WebView2` (Windows) / `~/.local/share/cael/caelcsv/WebKit` (Linux)

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+N` | New empty CSV |
| `Ctrl+O` | Open CSV/TSV file… |
| `Ctrl+S` | Save current file |
| `Ctrl+Shift+S` | Save As… |
| `Ctrl+R` / `F5` | Reload current file |
| `Ctrl+Z` | Undo last edit |
| `Ctrl+Y` / `Ctrl+Shift+Z` | Redo edit |
| `Enter` / `F2` | Edit focused cell inline (commits & moves down on `Enter`; `Shift+Enter` for newline in multiline cells) |
| `Tab` / `Shift+Tab` | Commit cell edit & move right / left |
| `Delete` / `Backspace` | Clear focused cell or selected range (undoable) |
| `Shift+Arrows` / `Shift+Click` / Drag | Select rectangular cell range |
| `Ctrl+A` | Select all visible cells |
| `Ctrl+C` / `Ctrl+V` | Copy cell/range (formula-safe TSV) / paste TSV or CSV grid (single undo step) |
| `Alt+←` / `Alt+→` / `Alt+0` | Resize focused column header width / reset width (or drag border, double-click to auto-fit) |
| Arrows / `Home` / `End` / `PageUp` / `PageDown` | Navigate grid cells (`Ctrl+Home` / `Ctrl+End` jump to table start / end) |
| `Shift+F10` | Open cell context menu |
| `Ctrl+F` | Toggle filter bar |
| `Ctrl+H` | Open Find & Replace (column-scoped, whole-cell & case-sensitive options) |
| `Ctrl+K` | Open Command Palette |
| `Ctrl+,` | Open Preferences… |
| `Ctrl+Shift+T` | Cycle Theme Mode (`System` / `Light` / `Dark`) |
| `Ctrl+Shift+P` | Toggle Always on Top |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom table font in / out / reset |
| `F11` | Toggle Fullscreen |
| `Esc` | Cancel cell edit, or close modal, palette, or filter bar |

## Building from Source

### Prerequisites

- **Windows:** Windows 10/11 (`x64` or `ARM64`), Rust toolchain, Visual Studio 2022 C++ Build Tools (`rc.exe`), and Microsoft Edge WebView2 Runtime.
- **Linux:** Stable Rust toolchain plus GTK 3, WebKitGTK 4.1, libsoup 3, pkg-config, and Fontconfig (`libgtk-3-dev libwebkit2gtk-4.1-dev libsoup-3.0-dev pkg-config fontconfig` on Debian/Ubuntu).

### Local Setup & Build

```powershell
Set-Location C:\path\to\caelcsv
powershell -ExecutionPolicy Bypass -File scripts\setup-local.ps1
powershell -ExecutionPolicy Bypass -File scripts\generate-fixtures.ps1
cargo test
cargo build --release
```

### Linux Build

```bash
cd /path/to/caelcsv
sudo apt update && sudo apt install -y libgtk-3-dev libwebkit2gtk-4.1-dev libsoup-3.0-dev pkg-config fontconfig
cargo test
cargo build --release
```

### Keeping `target/` Tidy

Run `python scripts/tidy_builds.py` after the last commit of a ticket or task to keep only the newest 4 dev builds and incremental caches and the newest 1 release build per package (`--look` previews, `--test` runs the self-tests). Do not run it while a build is active on Linux.

## Privacy Policy

This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

- **Zero telemetry:** CaelCSV collects no analytics, usage metrics, crash reports, or personal data. All preferences and recent-file history remain strictly on your device.
- **User-initiated network requests only:** Clicking **Check for Updates…** in the **About** dialog sends a single HTTPS request to the GitHub Releases API (`https://api.github.com/repos/cael-apps/caelcsv/releases/latest`) to check the latest tag.

## Code Signing Policy

Official release binaries are built exclusively via GitHub Actions from [https://github.com/cael-apps/caelcsv](https://github.com/cael-apps/caelcsv) with SLSA build-provenance attestations.

### Team Roles
- **Committers and Reviewers:** Repository administrators of `cael-apps/caelcsv` (`@vrabant`). All external pull requests are reviewed by a maintainer before merging.
- **Approvers:** Repository administrators of `cael-apps/caelcsv` (`@vrabant`), responsible for approving release builds for signing.

All accounts with commit, review, or signing-approval privileges enforce two-factor authentication (2FA).

## License

MIT License — see [LICENSE](LICENSE). Third-party font and crate attributions — see [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).
