//! Gives the Windows executable its icon and version details. Does nothing for other targets.

use std::{env, fs, path::Path};

const ICON: &str = "assets/app-icons/icon.ico";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON}");
    if var("CARGO_CFG_TARGET_OS") != "windows" {
        return;
    }

    let script = Path::new(&var("OUT_DIR")).join("storage-saver.rc");
    fs::write(&script, resource_script()).expect("could not write the resource script");
    // The icon's path is relative to the crate.
    embed_resource::compile(
        &script,
        embed_resource::ParamsIncludeDirs([var("CARGO_MANIFEST_DIR")]),
    )
    .manifest_required()
    .expect("could not embed the Windows resources");
}

/// GPUI embeds the application manifest (per-monitor DPI, common controls). Do not add another
/// here: a second one breaks linking. GPUI also takes the window icon from icon 1.
fn resource_script() -> String {
    let version = var("CARGO_PKG_VERSION");
    let numbers = format!(
        "{},{},{},0",
        var("CARGO_PKG_VERSION_MAJOR"),
        var("CARGO_PKG_VERSION_MINOR"),
        var("CARGO_PKG_VERSION_PATCH"),
    );
    let exe = concat!(env!("CARGO_PKG_NAME"), ".exe");
    // 0x40004 is Windows NT, 1 an application, 040904b0 US English in Unicode.
    format!(
        r#"1 ICON "{ICON}"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEOS 0x40004
FILETYPE 1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "Storage Saver"
      VALUE "FileVersion", "{version}"
      VALUE "OriginalFilename", "{exe}"
      VALUE "ProductName", "Storage Saver"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    )
}

fn var(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("Cargo did not set {name}"))
}
