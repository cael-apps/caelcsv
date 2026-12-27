# Third-Party Licenses & Notices

CaelCSV is licensed under the MIT License (`LICENSE`). It embeds the following open-source font assets via `cael-kit` (`cael-ui`) and builds on open-source Rust crates.

## Bundled Font Assets (via `cael-kit` / `cael-ui`)

| Font Family | Format | License | Source |
| --- | --- | --- | --- |
| **Atkinson Hyperlegible Next** (upright + italic variable, weights `200 800`) | WOFF2 | SIL OFL 1.1 (`cael-kit`: `crates/cael-ui/assets/fonts/OFL.txt`, https://openfontlicense.org/) | https://github.com/googlefonts/atkinson-hyperlegible-next (`7925f50f`) |
| **Atkinson Hyperlegible Mono** (upright + italic variable, weights `200 800`) | WOFF2 | SIL OFL 1.1 (`cael-kit`: `crates/cael-ui/assets/fonts/OFL.txt`, https://openfontlicense.org/) | https://github.com/googlefonts/atkinson-hyperlegible-next-mono (`154d5036`) |

## Rust Crates (`Cargo.toml`)

| Crate | License | Purpose |
| --- | --- | --- |
| `cael-core` / `cael-shell` / `cael-ui` | MIT | Shared CaelApps runtime, localization, fonts, themes, CSP, and UI chrome |
| `tao` | Apache-2.0 | Native windowing and event loop |
| `wry` | Apache-2.0 OR MIT | WebView2 / WebKitGTK embedding and custom protocols |
| `serde` / `serde_json` | MIT OR Apache-2.0 | Configuration and IPC JSON serialization |
| `rfd` | MIT | Native OS file and folder dialogs |
| `flate2` | MIT OR Apache-2.0 | Build-time gzip compression for embedded locale catalogs |
