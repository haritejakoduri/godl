//! Gives the Windows programs an icon, a version and a manifest. Programs
//! without them are likelier to be taken for malware, and the Start Menu
//! shortcut shows the icon.

use std::{env, fs, path::Path, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icons/godl.ico");
    println!("cargo:rerun-if-env-changed=GODL_RC");
    if env::var("CARGO_CFG_WINDOWS").is_err() {
        return;
    }
    // The release scripts name the compiler ("zig rc"), whose output only
    // LLVM's and Microsoft's linkers take.
    let compiler = match env::var("GODL_RC") {
        Ok(rc) => rc,
        Err(_) if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") => "rc".into(),
        Err(_) => return,
    };
    for (name, description) in [("godl", "godl - terminal download manager"), ("godl-setup", "godl installer")] {
        match resource(&compiler, name, description) {
            Ok(res) => println!("cargo:rustc-link-arg-bin={name}={res}"),
            Err(e) if env::var("GODL_RC").is_ok() => panic!("{compiler}: {e}"),
            Err(e) => println!("cargo:warning=no icon or version in {name}.exe: {compiler}: {e}"),
        }
    }
}

/// Returns the path of the compiled resources.
fn resource(compiler: &str, name: &str, description: &str) -> Result<String, String> {
    let root = env::var("CARGO_MANIFEST_DIR").unwrap();
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let numbers = version.replace('.', ",");
    let out = Path::new(&env::var("OUT_DIR").unwrap()).join(name);
    let (rc, res) = (out.with_extension("rc"), out.with_extension("res"));
    let icon = Path::new(&root).join("src/icons/godl.ico").display().to_string().replace('\\', "/");
    let manifest = MANIFEST.replace('"', "\"\"").lines().map(|l| format!("\"{l}\\n\"\n")).collect::<String>();
    let source = format!(
        r#"1 ICON "{icon}"
1 24
BEGIN
{manifest}END
1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
FILEOS 0x40004
FILETYPE 1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "{description}"
      VALUE "FileVersion", "{version}"
      VALUE "LegalCopyright", "MIT License"
      VALUE "OriginalFilename", "{name}.exe"
      VALUE "ProductName", "godl"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    fs::write(&rc, source).map_err(|e| e.to_string())?;
    let mut words = compiler.split_whitespace();
    let status = Command::new(words.next().unwrap_or("rc"))
        .args(words)
        .arg("/fo")
        .args([&res, &rc])
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(status.to_string());
    }
    Ok(res.display().to_string())
}

/// asInvoker keeps Windows from guessing that something called "setup" needs
/// an administrator; the rest asks for today's behavior.
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#;
