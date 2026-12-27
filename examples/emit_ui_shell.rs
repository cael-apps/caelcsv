use cael_core::fonts::UserFontsPayload;
use cael_core::i18n::{build_boot_payload, build_localizer, BUILTIN_COMMON_LOCALES};
use cael_core::themes::{ThemeInfo, BUILTIN_THEMES};
use cael_shell::csp::{build_csp, generate_nonce, CspOptions};
use cael_shell::webview::custom_protocol_origin;
use cael_ui::{get_asset, render_html_root_attrs_with_locale};
use caelcsv::config::CaelCsvConfig;
use caelcsv::engine::CsvDocument;
use caelcsv::html::build_index_html_with_css;
use caelcsv::i18n::BUILTIN_APP_LOCALES;
use caelcsv::{APP_META, APP_VERSION};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = PathBuf::from(
        std::env::args()
            .nth(1)
            .ok_or("usage: emit_ui_shell <out_dir>")?,
    );
    fs::create_dir_all(out_dir.join("cael").join("fonts"))?;

    let empty = BTreeMap::new();
    let cfg = CaelCsvConfig::default();
    let user_fonts = UserFontsPayload::default();

    let en_loc = build_localizer(
        "en-US",
        "en-US",
        BUILTIN_APP_LOCALES,
        BUILTIN_COMMON_LOCALES,
        &empty,
        &empty,
    )
    .0;
    let en_i18n = build_boot_payload(
        &APP_META,
        "system",
        "en-US",
        BUILTIN_APP_LOCALES,
        BUILTIN_COMMON_LOCALES,
        &empty,
        &empty,
        Vec::new(),
    );

    let themes_meta: Vec<ThemeInfo> = BUILTIN_THEMES
        .iter()
        .map(|(id, name, _)| ThemeInfo {
            id: (*id).to_string(),
            name: (*name).to_string(),
            is_user: false,
        })
        .collect();
    let default_css = BUILTIN_THEMES
        .iter()
        .find(|(id, _, _)| *id == "default")
        .map(|(_, _, css)| *css)
        .unwrap_or("");

    let nonce = generate_nonce();
    let app_origin = custom_protocol_origin(APP_META.slug);
    let csp = build_csp(&CspOptions {
        nonce: &nonce,
        app_origin: &app_origin,
        extra_img_origins: &[],
        allow_remote_https_images: false,
        allow_data_images: true,
        allow_unsafe_inline_styles: true,
    });
    let root_attrs = render_html_root_attrs_with_locale(
        en_loc.active_locale(),
        en_loc.dir().as_str(),
        "light",
        cfg.theme_mode_str(),
        cfg.boost_contrast,
        cfg.backdrop_blur,
    );
    let boot_json = serde_json::json!({
        "appName": APP_META.display_name,
        "version": APP_VERSION,
        "description": en_loc.t("caelcsv.app.description"),
        "repoUrl": APP_META.repo_url(),
        "licenseUrl": "https://opensource.org/license/mit",
        "iconUrl": "/icon-128.png",
        "themes": themes_meta,
        "themeWarnings": [],
        "config": {
            "themeMode": cfg.theme_mode_str(),
            "colorTheme": cfg.color_theme,
            "uiFont": cfg.ui_font,
            "monoFont": cfg.mono_font,
            "boostContrast": cfg.boost_contrast,
            "backdropBlur": cfg.backdrop_blur,
            "micaBackdrop": cfg.mica_backdrop,
            "matchTitlebarColor": cfg.match_titlebar_color,
            "gpuAcceleration": cfg.gpu_acceleration,
            "alwaysOnTop": cfg.always_on_top,
            "showMemoryMetrics": cfg.show_memory_metrics,
            "hasHeaderDefault": cfg.has_header_default,
            "zoomPercent": cfg.zoom_percent,
            "language": cfg.language,
        },
        "recentFiles": [],
        "isRegistered": false,
        "isWindows": cfg!(target_os = "windows"),
        "initialError": serde_json::Value::Null,
        "i18n": en_i18n,
        "userFonts": user_fonts,
    });
    let html = build_index_html_with_css(
        &nonce,
        &csp,
        &root_attrs,
        default_css,
        "",
        &boot_json,
        &en_loc,
    );
    fs::write(out_dir.join("index.html"), html)?;

    for path in [
        "/cael/base-tokens.css",
        "/cael/fonts.css",
        "/cael/chrome.css",
        "/cael/chrome.js",
        "/cael/i18n.js",
        "/cael/fonts/AtkinsonHyperlegibleNext-Variable.woff2",
        "/cael/fonts/AtkinsonHyperlegibleNext-Italic-Variable.woff2",
        "/cael/fonts/AtkinsonHyperlegibleMono-Variable.woff2",
        "/cael/fonts/AtkinsonHyperlegibleMono-Italic-Variable.woff2",
        "/cael/fonts/OFL.txt",
    ] {
        let asset = get_asset(path).ok_or_else(|| format!("missing asset {path}"))?;
        fs::write(out_dir.join(path.trim_start_matches('/')), asset.bytes)?;
    }

    fs::write(out_dir.join("app.css"), include_str!("../assets/app.css"))?;
    fs::write(out_dir.join("app.js"), include_str!("../assets/app.js"))?;
    fs::write(
        out_dir.join("icon-128.png"),
        include_bytes!("../assets/icon-128.png"),
    )?;

    let themes_json: Vec<serde_json::Value> = BUILTIN_THEMES
        .iter()
        .map(|(id, name, css)| {
            serde_json::json!({
                "id": id,
                "name": name,
                "is_user": false,
                "css": css,
            })
        })
        .collect();
    fs::write(
        out_dir.join("themes.json"),
        serde_json::to_vec(&themes_json)?,
    )?;

    let mut all_locales = serde_json::Map::new();
    for entry in BUILTIN_APP_LOCALES {
        let payload = build_boot_payload(
            &APP_META,
            entry.code,
            "en-US",
            BUILTIN_APP_LOCALES,
            BUILTIN_COMMON_LOCALES,
            &empty,
            &empty,
            Vec::new(),
        );
        all_locales.insert(entry.code.to_string(), serde_json::to_value(payload)?);
    }
    fs::write(
        out_dir.join("all_locales.json"),
        serde_json::to_vec(&all_locales)?,
    )?;

    let tmp_csv = out_dir.join("_sample.csv");
    let sample_csv = concat!(
        "Name,Amount,Formula\n",
        "Alice,12345.00,\"=CMD|' /C calc'!A0\"\n",
        "Bob,-10.50,\"  +1+1\"\n",
        "Carol,98765.40,normal\n",
        "Dave,42.25,safe\n",
        "Eve,1000.00,ok\n",
    );
    fs::write(&tmp_csv, sample_csv)?;
    let doc = CsvDocument::open(&tmp_csv, Some(b','), true)?;
    let summary = doc.summary();
    let rows = doc.row_slice(0, 50)?;
    let cancel = AtomicU64::new(1);
    let profile = doc.profile_columns(&cancel, 1)?;
    let _ = fs::remove_file(&tmp_csv);

    let fixtures = serde_json::json!({
        "summary": summary,
        "rows": rows,
        "profile": profile,
    });
    fs::write(
        out_dir.join("fixtures.json"),
        serde_json::to_vec(&fixtures)?,
    )?;

    Ok(())
}
