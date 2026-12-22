fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let file = "src/desktop/macos/screenshot.m";
        println!("cargo:rerun-if-changed={file}");
        // cc otherwise targets the SDK version and Clang can fold away
        // @available(macOS 14, *), bypassing Quartz on older systems.
        const TARGET: &str = "MACOSX_DEPLOYMENT_TARGET";
        println!("cargo:rerun-if-env-changed={TARGET}");
        let mut build = cc::Build::new();
        if std::env::var_os(TARGET).is_none() {
            build.env(TARGET, "11.0");
        }
        build.flag("-fobjc-arc").flag("-fblocks");
        // Cargo runs the same build script for tests and normal builds. Only
        // the Rust unit tests link this second copy of the bridge.
        let fixture = "tests/fixtures/screencapturekit.m";
        println!("cargo:rerun-if-changed={fixture}");
        build
            .clone()
            .file(fixture)
            .cargo_metadata(false)
            .compile("rustysky_capture_fixture");
        let recorder = "src/recording/macos_recorder.m";
        println!("cargo:rerun-if-changed={recorder}");
        build.clone().file(recorder).compile("rustysky_recorder");
        let input = "src/overlay/macos/input.m";
        println!("cargo:rerun-if-changed={input}");
        build.clone().file(input).compile("rustysky_input");
        build.file(file).compile("rustysky_capture");
        for framework in [
            "AVFoundation",
            "VideoToolbox",
            "CoreMedia",
            "CoreVideo",
            "AudioToolbox",
            "CoreGraphics",
        ] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-arg=-fapple-link-rtlib");
        println!("cargo:rustc-link-arg=-Wl,-weak_framework,ScreenCaptureKit");
    }

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_resources();
    }
}

/// Give each program its icon and the details that Windows shows about it.
fn embed_windows_resources() {
    #[cfg(windows)]
    for (program, description) in [
        ("rustysky", "RustySky"),
        ("rustysky-app", "RustySky"),
        ("rustysky-settings", "RustySky Settings"),
    ] {
        use std::{path::PathBuf, process::Command};

        let icon = "packaging/icons/rustysky.ico";
        println!("cargo:rerun-if-changed=build.rs");
        println!("cargo:rerun-if-changed={icon}");
        let var = |name: &str| std::env::var(name).unwrap_or_else(|e| panic!("{name}: {e}"));
        let version = format!("{}.0", var("CARGO_PKG_VERSION"));
        let numbers = version.replace('.', ",");
        let source = format!(
            r#"1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "{description}\0"
      VALUE "FileVersion", "{version}\0"
      VALUE "InternalName", "{program}\0"
      VALUE "LegalCopyright", "RustySky contributors (MIT OR Apache-2.0)\0"
      VALUE "OriginalFilename", "{program}.exe\0"
      VALUE "ProductName", "RustySky\0"
      VALUE "ProductVersion", "{version}\0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 1200
  END
END
"#
        );
        // Cargo runs this in the package folder, which the icon is relative to.
        let folder = PathBuf::from(var("OUT_DIR"));
        let script = folder.join(format!("{program}.rc"));
        std::fs::write(&script, source).expect("failed to write the resource script");
        let gnu = var("CARGO_CFG_TARGET_ENV") == "gnu";
        let object = folder.join(format!("{program}.{}", if gnu { "o" } else { "res" }));
        let mut compiler = if gnu {
            let mut windres = Command::new("windres");
            windres.args(["-O", "coff", "-o"]).arg(&object);
            windres
        } else {
            let mut rc = cc::windows_registry::find(&var("TARGET"), "rc.exe")
                .unwrap_or_else(|| Command::new("rc.exe"));
            rc.args(["/nologo", "/fo"]).arg(&object);
            rc
        };
        match compiler.arg(&script).output() {
            // The GNU toolchain comes without a resource compiler, and the
            // programs work without an icon.
            Err(_) if gnu => {
                println!("cargo:warning=windres is missing, so the programs have no icon");
                return;
            }
            Err(e) => panic!("failed to run the resource compiler: {e}"),
            Ok(output) if !output.status.success() => panic!(
                "the resource compiler failed with {}\n{}{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
            Ok(_) => println!("cargo:rustc-link-arg-bin={program}={}", object.display()),
        }
    }
}
