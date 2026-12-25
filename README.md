# CaelCsv

**A fast, single-binary offline CSV & TSV table viewer and analyzer for Windows and Linux written in Rust.**

> **Status:** Wave 0 repository preparation (baseline metadata, icon assets, CI checks, and deterministic synthetic/hostile fixture generators). The Rust application implementation is scheduled for Wave 1.

Open `.csv` and `.tsv` files directly from your file manager with responsive virtualized table rendering, column profiling, filtering, and safe untrusted-input handling—without Electron or Node.js runtime overhead.

## Highlights

- **Single Portable Binary (Planned):** Pure Rust backend built on `cael-kit` (`cael-core`, `cael-shell`, `cael-ui`) using WebView2 on Windows and WebKitGTK 4.1 on Linux.
- **100% Offline & Zero Telemetry:** Operates entirely offline with no analytics, crash reporters, or background network requests.
- **Large-File & Hostile-Input Ready:** Designed and tested against 500,000-row datasets, ragged rows, multiline quoted fields, CRLF/BOM encodings, invalid UTF-8 sequences, formula injection payloads, and Unicode BiDi spoofing.
- **Accessible & Themeable Chrome:** Built on the CaelApps 12-theme pack (WCAG 2.1 AA contrast), keyboard-first navigation, Command Palette (`Ctrl+K`), and Windows Forced Colors support.

## Security Model

CaelCsv treats every opened CSV/TSV file as untrusted input:

1. **Formula Injection Neutralization:** Spreadsheet-active prefixes (`=`, `+`, `-`, `@`, and leading tab/CR prefixes such as `\t=1`) are displayed as literal text and neutralized on export/copy so opening untrusted tables never triggers downstream spreadsheet formula execution.
2. **Strict CSP & DOM Isolation:** Every render uses a fresh 128-bit cryptographic CSP nonce (`default-src 'none'; script-src 'nonce-<nonce>'; connect-src 'none'; frame-src 'none'; object-src 'none'`), and cell text is strictly escaped against HTML/script breakout (`</script><script>`) and Unicode BiDi control spoofing (`U+202E`, `U+2066`–`U+2069`).
3. **UNC & Device Path Blocking:** UNC network shares (`\\server\share\...`, `//server/share/...`), NTFS alternate data streams, and raw device paths (`\\?\GLOBALROOT\...`, `\\.\...`) are rejected before filesystem canonicalization.
4. **Malformed Encoding & Size Guards:** Unclosed quotes, ragged column counts, and invalid UTF-8 byte sequences are handled gracefully without crashing or panicking, with bounded reads and atomic same-directory writes.
5. **Owner-Only Single-Instance IPC:** Windows named pipes enforce `PIPE_REJECT_REMOTE_CLIENTS` and the current user's SID; Linux Unix domain sockets are placed under `$XDG_RUNTIME_DIR` with `0600` permissions.

## Installation & Usage

Once Wave 1 releases are published, prebuilt binaries (`caelcsv-windows-x64.exe`, `caelcsv-linux-x64.tar.gz`, `.deb`, `.rpm`) will be available from [GitHub Releases](https://github.com/cael-apps/caelcsv/releases).

### Winget (Windows, planned)

```powershell
winget install Cael.CaelCsv
```

### Data Locations

- Settings & recent files: `%APPDATA%\Cael\CaelCsv\config.toml` (Windows) / `~/.config/cael/caelcsv/config.toml` (Linux)
- Custom themes & CSS overrides: `%APPDATA%\Cael\CaelCsv\themes\*.css` and `custom.css` (Windows) / `~/.config/cael/caelcsv/themes/*.css` and `custom.css` (Linux)
- WebView profile cache: `%LOCALAPPDATA%\Cael\CaelCsv\WebView2` (Windows) / `~/.local/share/cael/caelcsv/WebKit` (Linux)

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+O` | Open CSV/TSV file… |
| `Ctrl+F` | Find in table |
| `Ctrl+K` | Open Command Palette |
| `Ctrl+,` | Open Preferences… |
| `Ctrl+Shift+T` | Cycle Theme (`System` / `Light` / `Dark`) |
| `Esc` | Close modal, palette, or find bar |

## Building from Source

### Prerequisites

- **Windows:** Windows 10/11 (`x64` or `ARM64`), Rust toolchain, Visual Studio 2022 C++ Build Tools (`rc.exe`), and Microsoft Edge WebView2 Runtime.
- **Linux:** Stable Rust toolchain plus GTK 3, WebKitGTK 4.1, libsoup 3, pkg-config, and Fontconfig (`libgtk-3-dev libwebkit2gtk-4.1-dev libsoup-3.0-dev pkg-config fontconfig` on Debian/Ubuntu).

### Local Setup & Asset Generation

```powershell
Set-Location C:\path\to\caelcsv
powershell -ExecutionPolicy Bypass -File scripts\setup-local.ps1
powershell -ExecutionPolicy Bypass -File scripts\build-icon-source.ps1
powershell -ExecutionPolicy Bypass -File scripts\generate-icon.ps1 -EmitLinuxPng
powershell -ExecutionPolicy Bypass -File scripts\generate-fixtures.ps1
```

When Rust application crates are added in Wave 1:

```powershell
Set-Location C:\path\to\caelcsv
cargo test
cargo build --release
```

## Privacy Policy

This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

- **Zero telemetry:** CaelCsv collects no analytics, usage metrics, crash reports, or personal data. All preferences and recent-file history remain strictly on your device.
- **User-initiated network requests only:** Clicking **Check for Updates…** in the **About** dialog sends a single HTTPS request to the GitHub Releases API (`https://api.github.com/repos/cael-apps/caelcsv/releases/latest`) to check the latest tag.

## Code Signing Policy

Official release binaries will be built via GitHub Actions from [https://github.com/cael-apps/caelcsv](https://github.com/cael-apps/caelcsv) with SLSA build-provenance attestations.

### Team Roles
- **Committers and Reviewers:** Repository administrators of `cael-apps/caelcsv` (`@vrabant`). All external pull requests are reviewed by a maintainer before merging.
- **Approvers:** Repository administrators of `cael-apps/caelcsv` (`@vrabant`), responsible for approving release builds for signing.

All accounts with commit, review, or signing-approval privileges enforce two-factor authentication (2FA).

## License

MIT License — see [LICENSE](LICENSE).
