use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_windres() -> Option<PathBuf> {
    let candidates = [
        "llvm-windres",
        "x86_64-w64-mingw32-windres",
        "windres",
    ];
    for tool in candidates {
        if Command::new(tool)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return Some(PathBuf::from(tool));
        }
    }
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        let local_tool = Path::new(&local_app_data)
            .join("Tools")
            .join("llvm-mingw")
            .join("bin")
            .join("llvm-windres.exe");
        if local_tool.is_file() {
            return Some(local_tool);
        }
    }
    None
}

fn main() {
    println!("cargo:rerun-if-changed=assets/velox.rc");
    println!("cargo:rerun-if-changed=assets/velox.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let assets_dir = manifest_dir.join("assets");
    let rc_file = assets_dir.join("velox.rc");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let obj_file = out_dir.join("velox_res.o");

    let Some(windres) = find_windres() else {
        println!("cargo:warning=windres/llvm-windres not found; building without embedded PE icon");
        return;
    };

    let status = Command::new(&windres)
        .arg("--input-format=rc")
        .arg("--output-format=coff")
        .arg("-I")
        .arg(&assets_dir)
        .arg(&rc_file)
        .arg(&obj_file)
        .status()
        .expect("failed to invoke windres");

    assert!(status.success(), "windres failed compiling assets/velox.rc");
    println!("cargo:rustc-link-arg-bins={}", obj_file.display());
}
