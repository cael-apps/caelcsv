use cael_core::i18n::{
    build_boot_payload, build_localizer, detect_system_locale, export_merged_locale_json,
    load_dropin_dir, sanitize_config_language, I18nBootPayload, LocaleMeta, Localizer, RawCatalog,
    TextDir, BUILTIN_COMMON_LOCALES, DEFAULT_LOCALE,
};
use cael_core::AppMeta;
use std::collections::BTreeMap;

use crate::APP_META;

include!(concat!(env!("OUT_DIR"), "/builtin_locales.rs"));

fn load_dropins() -> (
    BTreeMap<String, RawCatalog>,
    BTreeMap<String, RawCatalog>,
    Vec<cael_core::i18n::LoadWarning>,
) {
    let (app_dropins, mut warnings) = load_dropin_dir(&APP_META.locales_dir(), "app");
    let (shared_dropins, shared_warnings) =
        load_dropin_dir(&AppMeta::shared_locales_dir(), "shared");
    warnings.extend(shared_warnings);
    (app_dropins, shared_dropins, warnings)
}

pub fn load_runtime_i18n(config_language: &str) -> (Localizer, I18nBootPayload) {
    let clean_config = sanitize_config_language(config_language);
    let system_locale = detect_system_locale();
    let (app_dropins, shared_dropins, warnings) = load_dropins();
    let (localizer, _build_warnings) = build_localizer(
        &clean_config,
        &system_locale,
        BUILTIN_APP_LOCALES,
        BUILTIN_COMMON_LOCALES,
        &app_dropins,
        &shared_dropins,
    );
    let payload = build_boot_payload(
        &APP_META,
        &clean_config,
        &system_locale,
        BUILTIN_APP_LOCALES,
        BUILTIN_COMMON_LOCALES,
        &app_dropins,
        &shared_dropins,
        warnings,
    );
    (localizer, payload)
}

pub fn build_export_locale_json(
    mode: &str,
    config_language: &str,
) -> Result<(String, String), String> {
    match mode {
        "english" => {
            let empty = BTreeMap::new();
            let (localizer, _warnings) = build_localizer(
                DEFAULT_LOCALE,
                DEFAULT_LOCALE,
                BUILTIN_APP_LOCALES,
                BUILTIN_COMMON_LOCALES,
                &empty,
                &empty,
            );
            let meta = LocaleMeta {
                code: DEFAULT_LOCALE.to_string(),
                name: "English (US)".to_string(),
                native_name: "English (US)".to_string(),
                dir: TextDir::Ltr,
                fallback: None,
            };
            let json = export_merged_locale_json(&localizer, &meta)?;
            Ok((format!("{}-{DEFAULT_LOCALE}.json", APP_META.slug), json))
        }
        "current" => {
            let (localizer, payload) = load_runtime_i18n(config_language);
            let active = localizer.active_locale();
            let summary = payload.available_locales.iter().find(|s| s.code == active);
            let (name, native_name) = match summary {
                Some(s) => (s.name.clone(), s.native_name.clone()),
                None => (active.to_string(), active.to_string()),
            };
            let fallback = if active == DEFAULT_LOCALE {
                None
            } else {
                Some(DEFAULT_LOCALE.to_string())
            };
            let meta = LocaleMeta {
                code: active.to_string(),
                name,
                native_name,
                dir: localizer.dir(),
                fallback,
            };
            let json = export_merged_locale_json(&localizer, &meta)?;
            Ok((format!("{}-{active}.json", APP_META.slug), json))
        }
        _ => Err("Unsupported export mode.".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cael_core::i18n::{
        decompress_catalog_gzip, parse_and_sanitize_catalog, MAX_DECOMPRESSED_BYTES,
    };
    use serde_json::Value;
    use std::path::Path;

    const EXPECTED_LOCALES: &[&str] = &["en-US", "en-GB", "ar", "uk", "ja"];

    fn is_forbidden_bidi(ch: char) -> bool {
        matches!(ch, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
    }

    #[test]
    fn test_all_builtin_locales_present_and_decompress() {
        assert_eq!(BUILTIN_APP_LOCALES.first().map(|l| l.code), Some("en-US"));
        assert_eq!(BUILTIN_APP_LOCALES.len(), EXPECTED_LOCALES.len());

        for expected in EXPECTED_LOCALES {
            let entry = BUILTIN_APP_LOCALES
                .iter()
                .find(|l| l.code == *expected)
                .unwrap_or_else(|| panic!("missing built-in locale {expected}"));
            let decompressed = decompress_catalog_gzip(entry.gzip_json, MAX_DECOMPRESSED_BYTES)
                .unwrap_or_else(|e| panic!("decompress {expected}: {e}"));
            assert!(
                entry.gzip_json.len() < decompressed.len(),
                "{expected}: gzip ({}) should be smaller than raw ({})",
                entry.gzip_json.len(),
                decompressed.len()
            );
            let cat = parse_and_sanitize_catalog(&decompressed, entry.code)
                .unwrap_or_else(|e| panic!("parse {expected}: {e}"));
            assert_eq!(cat.meta.code, entry.code);
            assert!(
                cat.strings.keys().all(|k| !k.starts_with("common.")),
                "{expected}: must not duplicate common.* keys"
            );
        }
    }

    #[test]
    fn test_raw_locale_files_clean_of_bidi_and_html() {
        let locales_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("locales");
        for code in EXPECTED_LOCALES {
            let path = locales_dir.join(format!("{code}.json"));
            let raw = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            assert!(
                !raw.chars().any(is_forbidden_bidi),
                "{code}.json contains forbidden BiDi control character"
            );
            assert!(
                !raw.contains('<') && !raw.contains('>'),
                "{code}.json contains disallowed '<' or '>'"
            );
        }
    }

    #[test]
    fn test_en_gb_is_strict_non_duplicating_delta() {
        let en_us_entry = BUILTIN_APP_LOCALES
            .iter()
            .find(|l| l.code == "en-US")
            .unwrap();
        let en_gb_entry = BUILTIN_APP_LOCALES
            .iter()
            .find(|l| l.code == "en-GB")
            .unwrap();

        let en_us_raw =
            decompress_catalog_gzip(en_us_entry.gzip_json, MAX_DECOMPRESSED_BYTES).unwrap();
        let en_gb_raw =
            decompress_catalog_gzip(en_gb_entry.gzip_json, MAX_DECOMPRESSED_BYTES).unwrap();

        let en_us_val: Value = serde_json::from_slice(&en_us_raw).unwrap();
        let en_gb_val: Value = serde_json::from_slice(&en_gb_raw).unwrap();
        let en_us_strings = en_us_val["strings"].as_object().unwrap();
        let en_gb_strings = en_gb_val["strings"].as_object().unwrap();

        assert_eq!(en_gb_entry.fallback, Some("en-US"));
        assert!(
            !en_gb_strings.is_empty(),
            "en-GB should override UK strings"
        );
        for (k, v) in en_gb_strings {
            let base = en_us_strings
                .get(k)
                .unwrap_or_else(|| panic!("en-GB orphan key {k}"));
            assert_ne!(v, base, "en-GB must not duplicate identical value for {k}");
        }

        let empty = BTreeMap::new();
        let (loc, _) = build_localizer(
            "en-GB",
            "en-US",
            BUILTIN_APP_LOCALES,
            BUILTIN_COMMON_LOCALES,
            &empty,
            &empty,
        );
        assert_eq!(loc.active_locale(), "en-GB");
        assert_eq!(loc.t("caelcsv.prefs.color_theme"), "Colour Theme");
        assert_eq!(loc.t("caelcsv.prefs.behavior"), "Behaviour");
        // Inherits keys omitted from en-GB.
        assert_eq!(loc.t("caelcsv.menu.reload"), "Reload");
    }

    #[test]
    fn test_ar_rtl_and_six_plural_forms() {
        let empty = BTreeMap::new();
        let (loc, _) = build_localizer(
            "ar",
            "en-US",
            BUILTIN_APP_LOCALES,
            BUILTIN_COMMON_LOCALES,
            &empty,
            &empty,
        );
        assert_eq!(loc.active_locale(), "ar");
        assert_eq!(loc.dir(), TextDir::Rtl);

        let f0 = loc.t_plural("caelcsv.count.rows", 0, &[]);
        let f1 = loc.t_plural("caelcsv.count.rows", 1, &[]);
        let f2 = loc.t_plural("caelcsv.count.rows", 2, &[]);
        let f3 = loc.t_plural("caelcsv.count.rows", 3, &[]);
        let f11 = loc.t_plural("caelcsv.count.rows", 11, &[]);
        let f100 = loc.t_plural("caelcsv.count.rows", 100, &[]);
        let forms: std::collections::HashSet<&str> = [
            f0.as_str(),
            f1.as_str(),
            f2.as_str(),
            f3.as_str(),
            f11.as_str(),
            f100.as_str(),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            forms.len(),
            6,
            "expected 6 distinct Arabic plural forms, got: {forms:?}"
        );
    }

    #[test]
    fn test_uk_four_plural_forms_and_ja() {
        let empty = BTreeMap::new();
        let (uk, _) = build_localizer(
            "uk",
            "en-US",
            BUILTIN_APP_LOCALES,
            BUILTIN_COMMON_LOCALES,
            &empty,
            &empty,
        );
        assert_eq!(uk.active_locale(), "uk");
        assert_eq!(uk.dir(), TextDir::Ltr);
        let u1 = uk.t_plural("caelcsv.count.rows", 1, &[]);
        let u2 = uk.t_plural("caelcsv.count.rows", 2, &[]);
        let u5 = uk.t_plural("caelcsv.count.rows", 5, &[]);
        assert_ne!(u1, u2);
        assert_ne!(u2, u5);
        assert_ne!(u1, u5);

        let (ja, _) = build_localizer(
            "ja",
            "en-US",
            BUILTIN_APP_LOCALES,
            BUILTIN_COMMON_LOCALES,
            &empty,
            &empty,
        );
        assert_eq!(ja.active_locale(), "ja");
        assert_eq!(ja.dir(), TextDir::Ltr);
        assert!(!ja.t_plural("caelcsv.count.rows", 5, &[]).is_empty());
        assert_ne!(ja.t("caelcsv.menu.file"), "File");
    }

    #[test]
    fn test_build_export_locale_json_roundtrips_and_rejects_unknown() {
        let (en_name, en_json) = build_export_locale_json("english", "ar").expect("export english");
        assert_eq!(en_name, "caelcsv-en-US.json");
        let en_cat = parse_and_sanitize_catalog(en_json.as_bytes(), "en-US")
            .expect("round-trip english export");
        assert_eq!(en_cat.meta.code, "en-US");
        assert!(en_cat.strings.contains_key("caelcsv.menu.file"));
        assert!(en_cat.strings.contains_key("common.prefs.title"));

        let (cur_name, cur_json) =
            build_export_locale_json("current", "ar").expect("export current ar");
        assert_eq!(cur_name, "caelcsv-ar.json");
        let cur_cat = parse_and_sanitize_catalog(cur_json.as_bytes(), "ar")
            .expect("round-trip current export");
        assert_eq!(cur_cat.meta.code, "ar");
        assert_eq!(cur_cat.meta.dir, TextDir::Rtl);

        assert!(build_export_locale_json("bogus", "en-US").is_err());
    }
}
