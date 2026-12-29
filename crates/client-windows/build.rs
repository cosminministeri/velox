use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn host_rc_arch_candidates() -> &'static [&'static str] {
    if cfg!(target_arch = "aarch64") {
        &["arm64", "x64", "x86"]
    } else if cfg!(target_arch = "x86") {
        &["x86", "x64"]
    } else {
        &["x64", "x86"]
    }
}

fn find_in_path(exe_name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(exe_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn parse_sdk_version(name: &str) -> Option<Vec<u32>> {
    let parts: Vec<u32> = name
        .split('.')
        .map(|segment| segment.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    if parts.is_empty() {
        None
    } else {
        Some(parts)
    }
}

fn find_rc_in_kits_bin(bin_dir: &Path) -> Option<PathBuf> {
    if !bin_dir.is_dir() {
        return None;
    }
    let arches = host_rc_arch_candidates();

    let mut versioned: Vec<(Vec<u32>, PathBuf)> = Vec::new();
    if let Ok(entries) = fs::read_dir(bin_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if let Some(ver) = entry.file_name().to_str().and_then(parse_sdk_version) {
                versioned.push((ver, path));
            }
        }
    }
    versioned.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, ver_dir) in versioned {
        for arch in arches {
            let candidate = ver_dir.join(arch).join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    for arch in arches {
        let candidate = bin_dir.join(arch).join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_msvc_rc() -> Option<PathBuf> {
    if let Some(in_path) = find_in_path("rc.exe") {
        return Some(in_path);
    }

    let arches = host_rc_arch_candidates();
    if let Ok(sdk_dir) = env::var("WindowsSdkDir") {
        let sdk_bin = Path::new(&sdk_dir).join("bin");
        if let Ok(sdk_ver) = env::var("WindowsSDKVersion") {
            let clean_ver = sdk_ver.trim_end_matches(['\\', '/']);
            if !clean_ver.is_empty() {
                for arch in arches {
                    let candidate = sdk_bin.join(clean_ver).join(arch).join("rc.exe");
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }
        if let Some(found) = find_rc_in_kits_bin(&sdk_bin) {
            return Some(found);
        }
    }

    let mut kit_bins: Vec<PathBuf> = Vec::new();
    for env_key in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Ok(base) = env::var(env_key) {
            kit_bins.push(Path::new(&base).join("Windows Kits").join("10").join("bin"));
            kit_bins.push(Path::new(&base).join("Windows Kits").join("8.1").join("bin"));
        }
    }
    let default_kits10 = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if !kit_bins.contains(&default_kits10) {
        kit_bins.push(default_kits10);
    }

    for bin_dir in kit_bins {
        if let Some(found) = find_rc_in_kits_bin(&bin_dir) {
            return Some(found);
        }
    }

    None
}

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
    println!("cargo:rerun-if-env-changed=WindowsSdkDir");
    println!("cargo:rerun-if-env-changed=WindowsSDKVersion");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let assets_dir = manifest_dir.join("assets");
    let rc_file = assets_dir.join("velox.rc");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let is_msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");

    if is_msvc {
        let res_file = out_dir.join("velox_res.res");
        if let Some(rc_exe) = find_msvc_rc() {
            let status = Command::new(&rc_exe)
                .arg("/nologo")
                .arg("/I")
                .arg(&assets_dir)
                .arg("/fo")
                .arg(&res_file)
                .arg(&rc_file)
                .status()
                .expect("failed to invoke rc.exe");

            assert!(status.success(), "rc.exe failed compiling assets/velox.rc");
            println!("cargo:rustc-link-arg-bins={}", res_file.display());
            return;
        }
        if let Some(windres) = find_windres() {
            let status = Command::new(&windres)
                .arg("--input-format=rc")
                .arg("--output-format=res")
                .arg("-I")
                .arg(&assets_dir)
                .arg(&rc_file)
                .arg(&res_file)
                .status()
                .expect("failed to invoke windres");

            assert!(status.success(), "windres failed compiling assets/velox.rc");
            println!("cargo:rustc-link-arg-bins={}", res_file.display());
            return;
        }
        println!("cargo:warning=rc.exe/windres not found; building without embedded PE icon");
        return;
    }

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
