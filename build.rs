use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let icon_path = manifest_dir.join("assets").join("icon.ico");
    if !icon_path.exists() {
        println!("cargo:warning=assets/icon.ico missing; skipping Win32 resource");
        return;
    }

    let pkg_ver = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_string());
    let core_ver = pkg_ver.split('-').next().unwrap_or(&pkg_ver);
    let mut ver_parts = core_ver.split('.');
    let maj: u16 = ver_parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let min: u16 = ver_parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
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
            VALUE "FileDescription", "CaelCsv CSV & TSV Table Viewer"
            VALUE "FileVersion", "{pkg_ver}"
            VALUE "InternalName", "caelcsv"
            VALUE "OriginalFilename", "caelcsv.exe"
            VALUE "ProductName", "CaelCsv"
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
