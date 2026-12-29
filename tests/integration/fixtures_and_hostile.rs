use cael_core::i18n::{
    build_boot_payload, build_localizer, parse_and_sanitize_catalog, BUILTIN_COMMON_LOCALES,
};
use cael_core::util::{canonical_local_path, contains_bidi_control, strip_bidi_controls};
use cael_shell::csp::{build_csp, generate_nonce, safe_json_for_script_tag, CspOptions};
use caelcsv::config::CaelCsvConfig;
use caelcsv::engine::{CsvDocument, CsvError, InferredType, LineEndingStyle, QueryParams};
use caelcsv::export::{export_filtered_csv, format_safe_csv_row, neutralize_formula_cell};
use caelcsv::html::{build_index_html, build_index_html_with_css, HtmlShellParams};
use caelcsv::i18n::BUILTIN_APP_LOCALES;
use caelcsv::{APP_META, APP_VERSION};
use std::collections::BTreeMap;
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
fn test_fixture_large_500k_index_slice_sort_filter_profile() {
    let path = fixture_path("large-500k.csv");
    assert!(path.exists(), "missing fixture: {}", path.display());

    let doc = CsvDocument::open(&path, None, true).expect("open large-500k.csv");
    assert_eq!(doc.delimiter, b',');
    assert_eq!(doc.data_row_count(), 500_000);
    assert_eq!(doc.col_count, 7);
    assert_eq!(
        doc.headers,
        vec!["id", "region", "category", "status", "amount", "score", "notes"]
    );
    assert_eq!(doc.diagnostics.invalid_utf8_bytes_replaced, 0);
    assert!(!doc.diagnostics.unclosed_quote_recovered);
    assert_eq!(doc.diagnostics.ragged_row_count, 0);

    let first = doc.row_slice(0, 1).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0][0], "1");

    let last = doc.row_slice(499_999, 1).unwrap();
    assert_eq!(last.len(), 1);
    assert_eq!(last[0][0], "500000");

    // Filter on region == "north" (column 1).
    let cancel = AtomicU64::new(1);
    let filtered = doc
        .query(
            &QueryParams {
                filter_text: "north".to_string(),
                filter_column: Some(1),
                sort_column: Some(4), // amount (numeric)
                sort_desc: true,
                case_sensitive: false,
            },
            &cancel,
            1,
        )
        .unwrap()
        .unwrap();
    assert!(filtered.len() > 50_000 && filtered.len() < 150_000);

    let top_two = doc.read_data_rows_by_indices(&filtered[..2]).unwrap();
    let a0: f64 = top_two[0][4].parse().unwrap();
    let a1: f64 = top_two[1][4].parse().unwrap();
    assert!(a0 >= a1, "expected descending numeric sort: {a0} < {a1}");
    assert_eq!(top_two[0][1], "north");

    // Profile columns (capped distinct set on `id` and `amount`).
    let profile = doc.profile_columns(&cancel, 1).unwrap();
    assert_eq!(profile.row_count, 500_000);
    assert_eq!(profile.columns.len(), 7);
    assert!(!profile.profile_truncated);
    assert_eq!(profile.columns[0].inferred_type, InferredType::Integer);
    assert!(profile.columns[0].is_capped);
    assert_eq!(profile.columns[0].min, Some(1.0));
    assert_eq!(profile.columns[0].max, Some(500_000.0));
    assert_eq!(profile.columns[1].inferred_type, InferredType::Text);
    assert!(!profile.columns[1].is_capped);
    assert_eq!(profile.columns[1].distinct_count, 5);
    assert_eq!(profile.columns[4].inferred_type, InferredType::Float);
}

#[test]
fn test_fixture_formula_injection_displayed_literally_and_neutralized() {
    let path = fixture_path("hostile/formula-injection.csv");
    let doc = CsvDocument::open(&path, None, true).expect("open formula-injection.csv");
    let rows = doc.row_slice(0, doc.data_row_count()).unwrap();
    assert_eq!(rows.len(), 7);

    // Every formula-active payload (rows 0..6: =, +, -, @, \t=, \r=) must be neutralized.
    for row in &rows[..6] {
        let payload = &row[1];
        let neutralized = neutralize_formula_cell(payload);
        assert!(
            neutralized.starts_with('\''),
            "payload not neutralized: {payload:?} -> {neutralized:?}"
        );
        assert_eq!(neutralized.as_ref(), format!("'{payload}"));
        let safe_line = format_safe_csv_row(row);
        assert!(
            safe_line.contains("'") && !safe_line.contains(",="),
            "unsafe csv line: {safe_line}"
        );
    }

    // Export and verify every dangerous payload is prefixed with `'`.
    let tmp = TempDir::new().unwrap();
    let canon = canonical_local_path(tmp.path()).unwrap();
    let out = canon.join("safe-export.csv");
    let written = export_filtered_csv(&doc, None, &out, Some(&canon), 1024 * 1024).unwrap();
    let exported_doc = CsvDocument::open(&written, None, true).unwrap();
    let exported_rows = exported_doc
        .row_slice(0, exported_doc.data_row_count())
        .unwrap();
    assert_eq!(exported_rows.len(), 7);
    for (i, erow) in exported_rows.iter().enumerate().take(6) {
        assert!(
            erow[1].starts_with('\''),
            "exported row {i} payload not prefixed: {:?}",
            erow[1]
        );
    }
    // Row 7 already starts with single quote `'=1+1`, kept verbatim.
    assert_eq!(exported_rows[6][1], "'=1+1");
}

#[test]
fn test_fixture_bidi_and_xss_neutralization() {
    let path = fixture_path("hostile/bidi-and-xss.csv");
    let doc = CsvDocument::open(&path, None, true).expect("open bidi-and-xss.csv");
    assert!(doc.diagnostics.had_bidi_controls);

    let summary = doc.summary();
    assert!(!contains_bidi_control(&summary.display_name));
    assert!(!contains_bidi_control(&summary.display_path));

    let rows = doc.row_slice(0, doc.data_row_count()).unwrap();
    assert_eq!(rows.len(), 5);
    assert!(contains_bidi_control(&rows[0][2]));
    assert!(!contains_bidi_control(&strip_bidi_controls(&rows[0][2])));
    assert_eq!(rows[2][2], "</script><script>alert(1)</script>");
    assert_eq!(rows[3][2], "<img src=x onerror=alert(1)>");
    assert_eq!(rows[4][2], "日本語 éüñ 🚀");

    // Verify rendered HTML & boot JSON contain zero raw </script> or <img onerror> breakout.
    let nonce = generate_nonce();
    let csp = build_csp(&CspOptions {
        nonce: &nonce,
        app_origin: "http://caelcsv.localhost",
        ..Default::default()
    });
    let boot = serde_json::json!({
        "summary": summary,
        "sampleRows": rows,
        "safeTitle": strip_bidi_controls(&rows[0][2]),
    });
    let safe_json = safe_json_for_script_tag(&boot);
    assert!(!safe_json.contains("</script>"));
    assert!(!safe_json.contains("<img"));

    let empty = BTreeMap::new();
    let (localizer, _) = build_localizer(
        "en-US",
        "en-US",
        BUILTIN_APP_LOCALES,
        BUILTIN_COMMON_LOCALES,
        &empty,
        &empty,
    );
    let html = build_index_html_with_css(
        &nonce,
        &csp,
        r#"lang="en" data-theme="dark""#,
        "html{} /* </style><script>alert(1)</script> */",
        "",
        &boot,
        &localizer,
    );
    assert!(!html.contains("<img src=x onerror=alert(1)>"));
    // The unified <style id="cael-theme-style"> block stays intact (no unescaped </style breakout).
    assert_eq!(html.to_ascii_lowercase().matches("</style").count(), 1);
    let after_theme_style = html.split("</style>").nth(1).unwrap();
    assert!(!after_theme_style.contains("<script>alert(1)</script>"));
    let after_head = html.split("</head>").nth(1).unwrap();
    assert!(!after_head.contains("<script>alert(1)</script>"));
    assert!(html.contains(&format!("script-src 'nonce-{nonce}';")));
}

#[test]
fn test_accent_overrides_order_omission_and_hostile_inputs() {
    let nonce = generate_nonce();
    let csp = build_csp(&CspOptions {
        nonce: &nonce,
        app_origin: "http://caelcsv.localhost",
        extra_img_origins: &[],
        allow_remote_https_images: false,
        allow_data_images: true,
        allow_unsafe_inline_styles: true,
    });
    let empty = BTreeMap::new();
    let (localizer, _) = build_localizer(
        "en-US",
        "en-US",
        BUILTIN_APP_LOCALES,
        BUILTIN_COMMON_LOCALES,
        &empty,
        &empty,
    );

    // 1. Default accents omit the override block.
    let default_boot = serde_json::json!({
        "config": {
            "accentLight": "default",
            "accentDark": "default",
        }
    });
    let default_html = build_index_html_with_css(
        &nonce,
        &csp,
        r#"lang="en" data-theme="light""#,
        "/* theme-marker */",
        "/* custom-marker */",
        &default_boot,
        &localizer,
    );
    assert!(default_html.contains(r#"<style id="cael-theme-style">"#));
    assert!(!default_html.contains("/* accent overrides */"));
    assert!(default_html.contains("/* theme-marker */"));
    assert!(default_html.contains("/* custom-marker */"));

    // 2. Configured accents sit strictly between theme CSS and custom.css.
    let accent_boot = serde_json::json!({
        "config": {
            "accentLight": "emerald",
            "accentDark": "#F5B83D",
        }
    });
    let accent_html = build_index_html_with_css(
        &nonce,
        &csp,
        r#"lang="en" data-theme="dark""#,
        "/* theme-marker */",
        "/* custom-marker */",
        &accent_boot,
        &localizer,
    );
    let theme_pos = accent_html.find("/* theme-marker */").unwrap();
    let accent_pos = accent_html.find("/* accent overrides */").unwrap();
    let custom_pos = accent_html.find("/* custom-marker */").unwrap();
    assert!(
        theme_pos < accent_pos && accent_pos < custom_pos,
        "expected theme ({theme_pos}) < accent ({accent_pos}) < custom ({custom_pos})"
    );
    assert!(accent_html.contains("--accent: #0d7a52;"));
    assert!(accent_html.contains("--accent: #f5b83d;"));
    assert!(accent_html.contains("--accent-fg: #000000;"));

    // 3. Hostile accent payloads are neutralized (omitted from style block, no breakout).
    let hostile_boot = serde_json::json!({
        "config": {
            "accentLight": "</style><script>alert(1)</script>",
            "accentDark": "rgb(1,2,3); background:url(x)",
        }
    });
    let hostile_html = build_index_html_with_css(
        &nonce,
        &csp,
        r#"lang="en" data-theme="dark""#,
        "/* theme-marker */",
        "/* custom-marker */",
        &hostile_boot,
        &localizer,
    );
    assert!(!hostile_html.contains("/* accent overrides */"));
    assert_eq!(
        hostile_html.to_ascii_lowercase().matches("</style").count(),
        1
    );
    let style_start = hostile_html
        .find(r#"<style id="cael-theme-style">"#)
        .expect("missing cael-theme-style");
    let style_end = hostile_html[style_start..]
        .find("</style>")
        .expect("missing closing style");
    let style_block = &hostile_html[style_start..style_start + style_end];
    assert!(!style_block.contains("background:url(x)"));
    assert!(!style_block.contains("<script"));
    assert!(!hostile_html.contains("<script>alert(1)</script>"));

    // 4. build_index_html sanitizes even an unclamped CaelCsvConfig before serializing __BOOT__.
    let unclamped_cfg = CaelCsvConfig {
        accent_light: "</style><script>alert(1)</script>".to_string(),
        accent_dark: "rgb(1,2,3); background:url(x)".to_string(),
        ..Default::default()
    };
    let empty_user_fonts = cael_core::fonts::UserFontsPayload::default();
    let full_hostile_html = build_index_html(&HtmlShellParams {
        cfg: &unclamped_cfg,
        system_dark: true,
        version: APP_VERSION,
        themes: &[],
        theme_warnings: &[],
        is_registered: false,
        initial_error: None,
        localizer: &localizer,
        i18n: &build_boot_payload(
            &APP_META,
            "en-US",
            "en-US",
            BUILTIN_APP_LOCALES,
            BUILTIN_COMMON_LOCALES,
            &empty,
            &empty,
            Vec::new(),
        ),
        user_fonts: &empty_user_fonts,
    });
    assert!(!full_hostile_html.contains("/* accent overrides */"));
    assert!(!full_hostile_html.contains("background:url(x)"));
    assert!(!full_hostile_html.contains("<script>alert(1)</script>"));
    assert!(full_hostile_html.contains(r#""accentLight":"default""#));
    assert!(full_hostile_html.contains(r#""accentDark":"default""#));
}

#[test]
fn test_fixture_crlf_bom_quotes_and_ragged_rows() {
    let path = fixture_path("hostile/crlf-bom-quotes.csv");
    let doc = CsvDocument::open(&path, None, true).expect("open crlf-bom-quotes.csv");
    assert!(doc.diagnostics.has_bom);
    assert_eq!(doc.diagnostics.line_ending, LineEndingStyle::CrLf);
    assert!(!doc.diagnostics.unclosed_quote_recovered);
    assert_eq!(doc.diagnostics.ragged_row_count, 2);
    assert_eq!(doc.headers[0], "id");
    assert!(!doc.headers[0].starts_with('\u{FEFF}'));
    assert_eq!(doc.col_count, 6); // expanded for row 3's 6 columns (id + 5 quoted)

    let rows = doc.row_slice(0, doc.data_row_count()).unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0][1], "Quoted, comma");
    assert_eq!(rows[0][2], "Line one\r\nLine two with \"escaped\" quotes");
    assert_eq!(rows[0][3], "ok");
    assert_eq!(rows[1].len(), 2);
    assert_eq!(rows[1][1], "Short ragged row");
    assert_eq!(rows[2].len(), 6);
    assert_eq!(rows[2][5], "extra_col");
    assert_eq!(rows[3][1], "Trailing spaces   ");
    assert_eq!(rows[3][2], "\"Leading quote\"");
}

#[test]
fn test_fixture_malformed_invalid_utf8_recovers() {
    let path = fixture_path("hostile/malformed-invalid-utf8.csv");
    let doc = CsvDocument::open(&path, None, true).expect("open malformed-invalid-utf8.csv");
    assert!(doc.diagnostics.invalid_utf8_bytes_replaced >= 2);
    assert!(doc.diagnostics.unclosed_quote_recovered);

    let rows = doc.row_slice(0, doc.data_row_count()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][0], "1");
    assert_eq!(rows[0][1], "ok");
    assert!(rows[0][2].contains('\u{FFFD}'));
    assert!(rows[0][2].contains("unclosed"));
}

#[test]
fn test_security_unc_device_ads_rejection_and_atomic_export_confinement() {
    for bad in [
        r"\\server\share\table.csv",
        r"//server/share/table.csv",
        r"\\?\GLOBALROOT\Device\Mup\a.csv",
        r"\\.\PhysicalDrive0",
        "table.csv:secret",
    ] {
        assert!(
            matches!(
                CsvDocument::open(Path::new(bad), None, true),
                Err(CsvError::Blocked(_))
            ),
            "expected Blocked for {bad}"
        );
    }

    let tmp = TempDir::new().unwrap();
    let canon = canonical_local_path(tmp.path()).unwrap();
    let src = canon.join("source.csv");
    std::fs::write(&src, "a,b\n1,2\n").unwrap();
    let doc = CsvDocument::open(&src, None, true).unwrap();

    let outside = canon.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    assert!(export_filtered_csv(
        &doc,
        None,
        &canon.join("out.csv"),
        Some(&outside),
        1024 * 1024
    )
    .is_err());
    assert!(export_filtered_csv(
        &doc,
        None,
        Path::new(r"\\server\share\out.csv"),
        None,
        1024 * 1024
    )
    .is_err());
}

#[test]
fn test_app_css_zero_hardcoded_hex_colors() {
    let css = include_str!("../../assets/app.css");
    let mut no_comments = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        no_comments.push_str(&rest[..start]);
        if let Some(end) = rest[start + 2..].find("*/") {
            rest = &rest[start + 2 + end + 2..];
        } else {
            rest = "";
            break;
        }
    }
    no_comments.push_str(rest);

    let bytes = no_comments.as_bytes();
    let mut brace_depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                brace_depth += 1;
                i += 1;
            }
            b'}' => {
                brace_depth = brace_depth.saturating_sub(1);
                i += 1;
            }
            b'#' if brace_depth > 0 => {
                let mut hex_len = 0usize;
                while i + 1 + hex_len < bytes.len() && bytes[i + 1 + hex_len].is_ascii_hexdigit() {
                    hex_len += 1;
                }
                let next_is_ident = i + 1 + hex_len < bytes.len()
                    && (bytes[i + 1 + hex_len].is_ascii_alphanumeric()
                        || bytes[i + 1 + hex_len] == b'-'
                        || bytes[i + 1 + hex_len] == b'_');
                if (3..=8).contains(&hex_len) && !next_is_ident {
                    let slice_before = &no_comments[..i];
                    let last_delim = slice_before.rfind(['{', ';', '}']).unwrap_or(0);
                    if slice_before[last_delim..].contains(':') {
                        panic!(
                            "Hardcoded hex color found in app.css: {}",
                            &no_comments[i..i + 1 + hex_len]
                        );
                    }
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
}

#[test]
fn test_csp_nonce_uniqueness_and_config_clamping() {
    let n1 = generate_nonce();
    let n2 = generate_nonce();
    assert_ne!(n1, n2);
    assert!(n1.len() >= 20);
    let csp = build_csp(&CspOptions {
        nonce: &n1,
        app_origin: "http://caelcsv.localhost",
        ..Default::default()
    });
    assert!(csp.contains(&format!("script-src 'nonce-{n1}';")));
    assert!(csp.contains("default-src 'none';"));

    let mut cfg = CaelCsvConfig {
        zoom_percent: 5,
        color_theme: "   ".to_string(),
        ..Default::default()
    };
    cael_shell::config_store::ClampableConfig::clamp(&mut cfg);
    assert_eq!(cfg.zoom_percent, 50);
    assert_eq!(cfg.color_theme, "default");
}

#[test]
fn test_html_arabic_rtl_and_hostile_dropin_escaping() {
    let empty = BTreeMap::new();
    let (ar_loc, _) = build_localizer(
        "ar",
        "en-US",
        BUILTIN_APP_LOCALES,
        BUILTIN_COMMON_LOCALES,
        &empty,
        &empty,
    );
    let ar_payload = build_boot_payload(
        &APP_META,
        "ar",
        "en-US",
        BUILTIN_APP_LOCALES,
        BUILTIN_COMMON_LOCALES,
        &empty,
        &empty,
        Vec::new(),
    );
    let cfg = CaelCsvConfig {
        language: "ar".to_string(),
        ..Default::default()
    };
    let empty_user_fonts = cael_core::fonts::UserFontsPayload::default();
    let html = build_index_html(&HtmlShellParams {
        cfg: &cfg,
        system_dark: true,
        version: APP_VERSION,
        themes: &[],
        theme_warnings: &[],
        is_registered: false,
        initial_error: None,
        localizer: &ar_loc,
        i18n: &ar_payload,
        user_fonts: &empty_user_fonts,
    });

    assert!(html.contains(r#"lang="ar""#), "missing lang=\"ar\"");
    assert!(html.contains(r#"dir="rtl""#), "missing dir=\"rtl\"");

    let i18n_pos = html
        .find(r#"src="/cael/i18n.js""#)
        .expect("missing /cael/i18n.js script");
    let chrome_pos = html
        .find(r#"src="/cael/chrome.js""#)
        .expect("missing /cael/chrome.js script");
    let app_pos = html
        .find(r#"src="/app.js""#)
        .expect("missing /app.js script");
    assert!(
        i18n_pos < chrome_pos && chrome_pos < app_pos,
        "scripts must load in order: i18n.js -> chrome.js -> app.js"
    );

    assert!(
        html.contains(r#"id="table-region" class="table-region" dir="ltr""#),
        "#table-region must stay dir=\"ltr\""
    );
    assert!(
        html.contains(r#"id="data-table" class="csv-table" dir="ltr""#),
        "#data-table must stay dir=\"ltr\""
    );
    assert!(
        html.contains(r#"id="inspector-value" class="inspector-value" dir="ltr""#),
        "#inspector-value must stay dir=\"ltr\""
    );
    assert!(html.contains(r#"data-i18n="caelcsv.empty.open_file""#));
    assert!(html.contains(r#"data-i18n-aria-label="caelcsv.a11y.toolbar""#));
    assert!(html.contains(r#"data-i18n-placeholder="caelcsv.filter.placeholder""#));
    assert!(html.contains(r#"data-i18n-title="caelcsv.filter.clear_title""#));
    assert!(html.contains(r#""i18n":{"#));

    // Hostile drop-in catalog: <script> breakout and unsafe BiDi override controls.
    let hostile_json = r#"{
        "_meta": {
            "code": "zz-TEST",
            "name": "Bad</script><script>alert(1)</script>\u202e",
            "nativeName": "Native\u202e<img src=x onerror=alert(1)>",
            "dir": "rtl",
            "fallback": "en-US"
        },
        "strings": {
            "caelcsv.empty.open_file": "</script><script>alert(2)</script>\u202eOpen\u2066Now\u2069",
            "caelcsv.a11y.skip_to_table": "Skip\u202e<img src=x onerror=alert(3)>",
            "common.a11y.context_menu": "Menu\u202e<b>bold</b>",
            "common.a11y.command_palette": "Cmd\u2067<svg onload=alert(4)>"
        }
    }"#;
    let hostile_cat = parse_and_sanitize_catalog(hostile_json.as_bytes(), "zz-TEST")
        .expect("parse hostile drop-in");
    let mut app_dropins = BTreeMap::new();
    app_dropins.insert("zz-TEST".to_string(), hostile_cat);
    let (hostile_loc, _) = build_localizer(
        "zz-TEST",
        "en-US",
        BUILTIN_APP_LOCALES,
        BUILTIN_COMMON_LOCALES,
        &app_dropins,
        &empty,
    );
    let hostile_payload = build_boot_payload(
        &APP_META,
        "zz-TEST",
        "en-US",
        BUILTIN_APP_LOCALES,
        BUILTIN_COMMON_LOCALES,
        &app_dropins,
        &empty,
        Vec::new(),
    );
    let hostile_cfg = CaelCsvConfig {
        language: "zz-TEST".to_string(),
        ..Default::default()
    };
    let hostile_html = build_index_html(&HtmlShellParams {
        cfg: &hostile_cfg,
        system_dark: true,
        version: APP_VERSION,
        themes: &[],
        theme_warnings: &[],
        is_registered: false,
        initial_error: None,
        localizer: &hostile_loc,
        i18n: &hostile_payload,
        user_fonts: &empty_user_fonts,
    });

    assert!(!hostile_html.contains("<script>alert(1)</script>"));
    assert!(!hostile_html.contains("<script>alert(2)</script>"));
    assert!(!hostile_html.contains("<img src=x onerror=alert(1)>"));
    assert!(!hostile_html.contains("<img src=x onerror=alert(3)>"));
    assert!(!hostile_html.contains("<svg onload=alert(4)>"));
    assert!(!hostile_html.contains("<b>bold</b>"));
    for ch in ['\u{202E}', '\u{2066}', '\u{2067}', '\u{2069}'] {
        assert!(
            !hostile_html.contains(ch),
            "forbidden BiDi control U+{:04X} leaked into rendered HTML/boot payload",
            ch as u32
        );
    }
    // Verify the boot script block itself has no raw </script> breakout.
    let boot_start = hostile_html
        .find("window.__BOOT__=")
        .expect("missing window.__BOOT__");
    let boot_end = hostile_html[boot_start..]
        .find("</script>")
        .expect("missing closing script tag");
    let boot_slice = &hostile_html[boot_start..boot_start + boot_end];
    assert!(!boot_slice.contains("<img"));
    assert!(!boot_slice.contains("<script"));
}

#[test]
fn test_cael_protocol_serves_bundled_and_rejects_hostile_user_fonts() {
    use cael_core::fonts::UserFontStore;
    use cael_shell::protocol::resolve_cael_asset;

    let store = UserFontStore::new();
    let bundled = resolve_cael_asset(
        "/cael/fonts/AtkinsonHyperlegibleNext-Variable.woff2",
        Some(&store),
    )
    .expect("bundled Atkinson Next font should resolve");
    assert_eq!(bundled.mime, "font/woff2");
    assert!(bundled.bytes.starts_with(b"wOF2"));

    assert!(resolve_cael_asset("/cael/user-fonts/../secret", Some(&store)).is_none());
    assert!(resolve_cael_asset("/cael/user-fonts/UF-1-0", Some(&store)).is_none());
    assert!(
        resolve_cael_asset("/cael/user-fonts/uf-999-0-0000000000000000", Some(&store)).is_none()
    );
}
