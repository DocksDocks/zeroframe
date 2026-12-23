#[path = "src/coff_rsrc.rs"]
mod coff_rsrc;

use std::fs;
use std::path::PathBuf;

const MSVC_DELAYLOAD_DLLS: &[&str] = &[
    "winhttp.dll",
    "crypt32.dll",
    "uiautomationcore.dll",
    "shell32.dll",
    "ole32.dll",
    "oleaut32.dll",
    "combase.dll",
    "dwmapi.dll",
    "uxtheme.dll",
    "imm32.dll",
    "shlwapi.dll",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/coff_rsrc.rs");
    println!("cargo:rerun-if-changed=manifests/app.manifest");
    println!("cargo:rerun-if-changed=manifests/app.debug.manifest");
    println!("cargo:rerun-if-changed=../../assets/zeroframe.ico");
    println!("cargo:rerun-if-env-changed=PROFILE");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    assert_eq!(
        target_arch, "x86_64",
        "zeroframe-app COFF .rsrc emitter only targets x86_64 on Windows (got `{target_arch}`)"
    );

    let manifest_dir = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is not set"),
    );
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR is not set"));
    let profile = std::env::var("PROFILE").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_owned());

    let manifest_rel = if profile == "release" || profile == "ci-release" {
        "manifests/app.manifest"
    } else {
        "manifests/app.debug.manifest"
    };

    let ico_path = manifest_dir.join("../../assets/zeroframe.ico");
    let manifest_path = manifest_dir.join(manifest_rel);

    let ico_bytes = fs::read(&ico_path)
        .unwrap_or_else(|e| panic!("failed to read `{}`: {e}", ico_path.display()));
    let manifest_bytes = fs::read(&manifest_path)
        .unwrap_or_else(|e| panic!("failed to read `{}`: {e}", manifest_path.display()));

    let meta = coff_rsrc::VersionMetadata {
        version: &version,
        file_description: "Zeroframe — Windows 11 debloat and latency optimizer",
        product_name: "Zeroframe",
        company_name: "Zeroframe",
        original_filename: "Zeroframe.App.exe",
        internal_name: "Zeroframe.App",
    };

    let obj_bytes = coff_rsrc::build_coff_rsrc(&ico_bytes, &manifest_bytes, &meta)
        .unwrap_or_else(|e| panic!("failed to build Windows COFF resources: {e}"));

    let obj_name = if target_env == "msvc" {
        "zeroframe_res.obj"
    } else {
        "zeroframe_res.o"
    };
    let obj_path = out_dir.join(obj_name);
    if !fs::read(&obj_path).is_ok_and(|existing| existing == obj_bytes) {
        fs::write(&obj_path, &obj_bytes)
            .unwrap_or_else(|e| panic!("failed to write `{}`: {e}", obj_path.display()));
    }

    // Scoped strictly to zeroframe-app so test binaries keep default asInvoker execution.
    println!(
        "cargo:rustc-link-arg-bin=zeroframe-app={}",
        obj_path.display()
    );

    if target_env == "msvc" {
        println!("cargo:rustc-link-arg-bin=zeroframe-app=/DEPENDENTLOADFLAG:0x800");
        println!("cargo:rustc-link-arg-bin=zeroframe-app=delayimp.lib");
        for dll in MSVC_DELAYLOAD_DLLS {
            println!("cargo:rustc-link-arg-bin=zeroframe-app=/DELAYLOAD:{dll}");
        }
        println!("cargo:rustc-link-arg-bin=zeroframe-app=/IGNORE:4199");
    }
}
