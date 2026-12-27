use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::Value;

struct LocaleBuildEntry {
    code: String,
    name: String,
    native_name: String,
    dir: &'static str,
    fallback: Option<String>,
    gz_file: String,
}

fn generate_builtin_locales(manifest_dir: &Path, out_dir: &Path) {
    println!("cargo:rerun-if-changed=locales");
    let locales_dir = manifest_dir.join("locales");
    let mut entries: Vec<LocaleBuildEntry> = Vec::new();

    if let Ok(read_dir) = std::fs::read_dir(&locales_dir) {
        let mut paths: Vec<PathBuf> = read_dir
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
            })
            .collect();
        paths.sort();

        for path in paths {
            let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            println!("cargo:rerun-if-changed=locales/{file_name}");

            let raw = std::fs::read(&path).unwrap_or_else(|e| panic!("read {file_name}: {e}"));
            let value: Value = serde_json::from_slice(&raw)
                .unwrap_or_else(|e| panic!("parse {file_name} JSON: {e}"));
            let obj = value
                .as_object()
                .unwrap_or_else(|| panic!("{file_name}: root must be a JSON object"));
            assert!(
                obj.keys().all(|k| k == "_meta" || k == "strings"),
                "{file_name}: unexpected top-level key (only '_meta' and 'strings' allowed)"
            );
            let meta = obj
                .get("_meta")
                .and_then(Value::as_object)
                .unwrap_or_else(|| panic!("{file_name}: missing '_meta' object"));
            assert!(
                obj.get("strings").is_some_and(Value::is_object),
                "{file_name}: 'strings' must be a JSON object"
            );

            for required in ["code", "name", "nativeName", "dir", "fallback"] {
                assert!(
                    meta.contains_key(required),
                    "{file_name}: '_meta' missing required key '{required}'"
                );
            }

            let code = meta
                .get("code")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| panic!("{file_name}: '_meta.code' must be a non-empty string"))
                .to_string();
            assert_eq!(
                code, stem,
                "{file_name}: '_meta.code' ({code}) must match file stem ({stem})"
            );
            assert!(
                code.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
                "{file_name}: invalid locale code characters in '{code}'"
            );

            let name = meta
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| panic!("{file_name}: '_meta.name' must be a non-empty string"))
                .to_string();
            let native_name = meta
                .get("nativeName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    panic!("{file_name}: '_meta.nativeName' must be a non-empty string")
                })
                .to_string();
            let dir = match meta.get("dir").and_then(Value::as_str) {
                Some("rtl") => "cael_core::i18n::TextDir::Rtl",
                Some("ltr") => "cael_core::i18n::TextDir::Ltr",
                Some(other) => panic!("{file_name}: invalid '_meta.dir' value '{other}'"),
                None => panic!("{file_name}: '_meta.dir' must be 'ltr' or 'rtl'"),
            };
            let fallback = match meta.get("fallback") {
                Some(Value::Null) => None,
                Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
                _ => panic!("{file_name}: '_meta.fallback' must be a non-empty string or null"),
            };

            let minified = serde_json::to_vec(&value)
                .unwrap_or_else(|e| panic!("minify {file_name} JSON: {e}"));
            let mut encoder = GzEncoder::new(Vec::new(), Compression::best());
            encoder
                .write_all(&minified)
                .unwrap_or_else(|e| panic!("gzip {file_name}: {e}"));
            let compressed = encoder
                .finish()
                .unwrap_or_else(|e| panic!("finish gzip {file_name}: {e}"));

            let gz_file = format!("builtin_locale_{code}.json.gz");
            std::fs::write(out_dir.join(&gz_file), compressed)
                .unwrap_or_else(|e| panic!("write {gz_file}: {e}"));

            entries.push(LocaleBuildEntry {
                code,
                name,
                native_name,
                dir,
                fallback,
                gz_file,
            });
        }
    }

    entries.sort_by(|a, b| match (a.code == "en-US", b.code == "en-US") {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.code.cmp(&b.code),
    });

    let mut out =
        String::from("pub const BUILTIN_APP_LOCALES: &[cael_core::i18n::EmbeddedLocale] = &[\n");
    for entry in &entries {
        let fallback_expr = match &entry.fallback {
            Some(fb) => format!("Some({fb:?})"),
            None => "None".to_string(),
        };
        out.push_str(&format!(
            "    cael_core::i18n::EmbeddedLocale {{\n        code: {:?},\n        name: {:?},\n        native_name: {:?},\n        dir: {},\n        fallback: {},\n        gzip_json: include_bytes!(concat!(env!(\"OUT_DIR\"), \"/{}\")),\n    }},\n",
            entry.code, entry.name, entry.native_name, entry.dir, fallback_expr, entry.gz_file
        ));
    }
    out.push_str("];\n");

    std::fs::write(out_dir.join("builtin_locales.rs"), out).expect("write builtin_locales.rs");
}

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    generate_builtin_locales(&manifest_dir, &out_dir);

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let icon_path = manifest_dir.join("assets").join("icon.ico");
    if !icon_path.exists() {
        println!("cargo:warning=assets/icon.ico missing; skipping Win32 resource");
        return;
    }

    let pkg_ver = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.2.0".to_string());
    let core_ver = pkg_ver.split('-').next().unwrap_or(&pkg_ver);
    let mut ver_parts = core_ver.split('.');
    let maj: u16 = ver_parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let min: u16 = ver_parts.next().and_then(|s| s.parse().ok()).unwrap_or(2);
    let pat: u16 = ver_parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let rc_ver = format!("{maj},{min},{pat},0");

    let icon_escaped = icon_path.to_string_lossy().replace('\\', "/");
    let rc_content = format!(
        r#"1 ICON "{icon_escaped}"

1 VERSIONINFO
FILEVERSION {rc_ver}
PRODUCTVERSION {rc_ver}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "FileDescription", "CaelCSV CSV & TSV Table Viewer"
            VALUE "FileVersion", "{pkg_ver}"
            VALUE "InternalName", "caelcsv"
            VALUE "OriginalFilename", "caelcsv.exe"
            VALUE "ProductName", "CaelCSV"
            VALUE "ProductVersion", "{pkg_ver}"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );

    let rc_path = out_dir.join("caelcsv.rc");
    let res_path = out_dir.join("caelcsv.res");
    std::fs::write(&rc_path, rc_content).expect("write caelcsv.rc");

    let status = Command::new("rc.exe")
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status();

    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg-bin=caelcsv={}", res_path.display());
        }
        Ok(s) => {
            println!("cargo:warning=rc.exe exited with status {s}; icon resource skipped");
        }
        Err(e) => {
            println!("cargo:warning=rc.exe not invoked ({e}); icon resource skipped");
        }
    }
}
