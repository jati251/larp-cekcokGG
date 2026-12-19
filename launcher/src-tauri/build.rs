use std::{env, fs, path::PathBuf};

include!("../../crates/larp-gpu/src/retired_shaders.rs");

fn emit_shipped_shaders() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let shaders_dir = manifest_dir.join("../../shaders/replace");
    println!("cargo:rerun-if-changed=../../crates/larp-gpu/src/retired_shaders.rs");
    println!("cargo:rerun-if-changed={}", shaders_dir.display());

    let mut names: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(&shaders_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
                continue;
            };
            let shipped = match ext.to_ascii_lowercase().as_str() {
                "hlsl" => path.with_extension("dxil"),
                "views" | "interface" | "cbvs" | "srvs" | "tsrvs" | "tuavs" => path,
                _ => continue,
            };
            if let Some(name) = shipped.file_name().and_then(|n| n.to_str()) {
                names.push(name.to_ascii_lowercase());
            }
        }
    }
    names.sort();
    names.dedup();

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let mut code = String::from("pub(crate) const SHIPPED_SHADERS: &[&str] = &[\n");
    for name in &names {
        code.push_str(&format!("    {name:?},\n"));
    }
    code.push_str("];\n");
    code.push_str("pub(crate) const RELEASE_SHADERS: &[&str] = &[\n");
    for name in &names {
        if let Some((stem, _)) = name.rsplit_once('.') && !RETIRED.contains(&stem) {
            code.push_str(&format!("    {name:?},\n"));
        }
    }
    code.push_str("];\n");
    let built_hash = compute_built_shader_pack_hash(&manifest_dir, &names);
    match built_hash {
        Some(ref hex) => code.push_str(&format!("pub(crate) const BUILT_SHADER_PACK_SHA256: Option<&str> = Some({hex:?});\n")),
        None => code.push_str("pub(crate) const BUILT_SHADER_PACK_SHA256: Option<&str> = None;\n"),
    }
    fs::write(out_dir.join("shipped_shaders.rs"), code).unwrap();
}

fn compute_built_shader_pack_hash(manifest_dir: &std::path::Path, all_names: &[String]) -> Option<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;

    const SHADOW_OD: &str = "nvidia-od/191ecaed66eea3b1.compute.dxil";
    let built_dir = manifest_dir.join("../../target/shader-replace");
    println!("cargo:rerun-if-changed={}", built_dir.display());
    if !built_dir.is_dir() {
        return None;
    }

    let mut manifest_names: Vec<&str> = all_names
        .iter()
        .filter_map(|name| {
            let (stem, _) = name.rsplit_once('.')?;
            (!RETIRED.contains(&stem)).then_some(name.as_str())
        })
        .collect();
    manifest_names.push(SHADOW_OD);
    manifest_names.sort_unstable();

    let mut pack = Sha256::new();
    for &name in &manifest_names {
        let path = built_dir.join(name);
        println!("cargo:rerun-if-changed={}", path.display());
        let mut file = fs::File::open(&path).ok()?;
        let len = file.metadata().ok()?.len();
        if !(1..=16 * 1024 * 1024).contains(&len) {
            return None;
        }
        let mut digest = Sha256::new();
        let read = std::io::copy(&mut file.by_ref().take(len + 1), &mut digest).ok()?;
        if read != len {
            return None;
        }
        pack.update(name.as_bytes());
        pack.update([0]);
        pack.update(digest.finalize());
    }
    Some(format!("{:x}", pack.finalize()))
}

/// Loads every static import from System32 (`LOAD_LIBRARY_SEARCH_SYSTEM32`),
/// never from the launcher's folder, where game mods may have left their own
/// `winmm.dll` or `dxgi.dll`. Windows applies it before `main`, which limits
/// later loads itself (see src/platform/windows/dll_search.rs).
fn limit_imports_to_system32() {
    let target = |key: &str| env::var(key).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") == "windows" && target("CARGO_CFG_TARGET_ENV") == "msvc" {
        println!("cargo:rustc-link-arg-bin=larp-launcher=/DEPENDENTLOADFLAG:0x800");
    }
}

fn main() {
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-changed=icons/icon.png");
    // Release identity checked by scripts/build-release.ps1 (see apps/larp/build.rs).
    println!("cargo:rerun-if-env-changed=CEKCOKGG_BUILD_ID");
    println!("cargo:rerun-if-env-changed=VODKA_BUILD_ID");
    let id = env::var("CEKCOKGG_BUILD_ID")
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| env::var("VODKA_BUILD_ID").ok().filter(|v| !v.is_empty()));
    let id_val = id.as_deref().unwrap_or("dev");
    println!("cargo:rustc-env=CEKCOKGG_BUILD_ID={id_val}");
    println!("cargo:rustc-env=VODKA_BUILD_ID={id_val}");
    println!("cargo:rerun-if-env-changed=VODKA_SOURCE_COMMIT");
    let commit = env::var("VODKA_SOURCE_COMMIT").unwrap_or_else(|_| "dev".into());
    println!("cargo:rustc-env=VODKA_SOURCE_COMMIT={commit}");
    emit_shipped_shaders();
    limit_imports_to_system32();
    tauri_build::build();
}
