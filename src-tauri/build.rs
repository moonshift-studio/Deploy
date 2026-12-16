use std::{
    env, fs,
    path::{Path, PathBuf},
};

/// deploy embeds everything an app needs at build time. The consuming app
/// (which depends on deploy as its installer) points DEPLOY_APP_CONFIG at its
/// own `app-pack.json`; all paths inside it resolve relative to that file.
/// There are no defaults: without a config, deploy has nothing to install.
fn main() {
    tauri_build::build();

    let config_path = env::var("DEPLOY_APP_CONFIG").unwrap_or_else(|_| {
        // Dev fallback: without a config, use the local dev pack so
        // `tauri dev` works out of the box for UI testing.
        let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("dev-app-pack.json");
        println!(
            "cargo:warning=deploy: DEPLOY_APP_CONFIG not set; using dev app pack {}",
            dev.display()
        );
        dev.to_string_lossy().into_owned()
    });
    let config_path = PathBuf::from(&config_path);
    println!("cargo:rerun-if-env-changed=DEPLOY_APP_CONFIG");
    println!("cargo:rerun-if-changed={}", config_path.display());
    let base = config_path.parent().unwrap().to_path_buf();

    let cfg: serde_json::Value = match fs::read_to_string(&config_path) {
        Ok(text) => serde_json::from_str(&text)
            .unwrap_or_else(|e| panic!("{} is not valid JSON: {e}", config_path.display())),
        Err(e) => panic!("could not read {}: {e}", config_path.display()),
    };

    let version_source = cfg["versionSource"].as_str().unwrap_or("");
    let version = if version_source.is_empty() {
        "0.0.0".to_string()
    } else {
        let p = base.join(version_source);
        println!("cargo:rerun-if-changed={}", p.display());
        let text = fs::read_to_string(&p).unwrap_or_else(|e| panic!("versionSource missing: {e}"));
        // Apps may be npm/Tauri projects (JSON with a "version" key) or native
        // Rust crates (Cargo.toml, TOML with a [package] version).
        read_version(&text).unwrap_or_else(|| {
            panic!(
                "deploy: could not read a version from {} (expected a JSON \"version\" key or a [package] version)",
                p.display()
            )
        })
    };

    let mut item_codes = Vec::new();
    let mut file_count = 0usize;
    let mut payload_bytes = 0usize;
    if let Some(payload) = cfg["payload"].as_array() {
        for item in payload {
            let rel_path = item["path"].as_str().unwrap_or_default();
            let src = base.join(rel_path);
            let dest = item["dest"].as_str().unwrap_or_default().to_string();
            let is_dir = item["dir"].as_bool().unwrap_or(false) || src.is_dir();

            let mut files: Vec<(String, PathBuf)> = Vec::new();
            if is_dir {
                if !src.is_dir() {
                    panic!("deploy: payload directory missing: {} (build the app first)", src.display());
                }
                collect_files(&src, &src, &mut files);
                if files.is_empty() {
                    panic!("deploy: payload directory is empty: {}", src.display());
                }
            } else {
                println!("cargo:rerun-if-changed={}", src.display());
                if !src.is_file() {
                    panic!(
                        "deploy: payload file missing: {} (build the app first)",
                        src.display()
                    );
                }
                let name = item["name"]
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| src.file_name().map(|n| n.to_string_lossy().to_string()))
                    .unwrap_or_default();
                files.push((name, src));
            }

            let mut file_codes = String::new();
            for (name, path) in files {
                println!("cargo:rerun-if-changed={}", path.display());
                payload_bytes += fs::metadata(&path).map(|m| m.len() as usize).unwrap_or(0);
                file_count += 1;
                file_codes.push_str(&format!(
                    "    PayloadFile {{ name: {name:?}, bytes: include_bytes!({src:?}) }},\n",
                    name = name,
                    src = slash(&path)
                ));
            }
            item_codes.push(format!(
                "PayloadItem {{ dest: {dest:?}, is_dir: {is_dir}, files: &[\n{file_codes}] }},\n",
                dest = dest,
                is_dir = is_dir,
                file_codes = file_codes
            ));
        }
    }

    let embed = |key: &str| -> (bool, String) {
        match cfg[key].as_str().filter(|s| !s.is_empty()) {
            Some(rel) => {
                let p = base.join(rel);
                println!("cargo:rerun-if-changed={}", p.display());
                if p.is_file() {
                    (true, slash(&p))
                } else {
                    println!(
                        "cargo:warning=deploy: {} not found at {} (skipped)",
                        key,
                        p.display()
                    );
                    (false, String::new())
                }
            }
            None => (false, String::new()),
        }
    };
    let (has_icon, icon_path) = embed("iconPath");
    let (has_cert, cert_path) = embed("certPath");
    let (has_msix, msix_path) = embed("msixPath");

    let out = env::var("OUT_DIR").unwrap();
    let mut code = String::new();
    code.push_str(&format!(
        "pub static APPPACK_JSON: &str = r##\"{}\"##;\n",
        cfg.to_string().replace("\"##", "\\\"##")
    ));
    code.push_str(&format!("pub static APP_VERSION: &str = {version:?};\n"));
    code.push_str("pub struct PayloadFile { pub name: &'static str, pub bytes: &'static [u8] }\n");
    code.push_str(
        "pub struct PayloadItem { pub dest: &'static str, pub is_dir: bool, pub files: &'static [PayloadFile] }\n",
    );
    code.push_str("pub static PAYLOAD_ITEMS: &[PayloadItem] = &[\n");
    for item in &item_codes {
        code.push_str(item);
    }
    code.push_str("];\n");
    code.push_str(&format!("pub static PAYLOAD_FILE_COUNT: usize = {file_count};\n"));
    code.push_str(&format!("pub static PAYLOAD_BYTES: usize = {payload_bytes};\n"));
    code.push_str(&format!(
        "pub static ICON_PNG: Option<&[u8]> = {};\n",
        if has_icon {
            format!("Some(include_bytes!({icon_path:?}))")
        } else {
            "None".to_string()
        }
    ));
    code.push_str(&format!(
        "pub static CERT_CER: Option<&[u8]> = {};\n",
        if has_cert {
            format!("Some(include_bytes!({cert_path:?}))")
        } else {
            "None".to_string()
        }
    ));
    code.push_str(&format!(
        "pub static IDENTITY_MSIX: Option<&[u8]> = {};\n",
        if has_msix {
            format!("Some(include_bytes!({msix_path:?}))")
        } else {
            "None".to_string()
        }
    ));
    fs::write(Path::new(&out).join("deploy_assets.rs"), code).unwrap();
}

/// Reads the app version out of a JSON or TOML versionSource file.
fn read_version(text: &str) -> Option<String> {
    // Windows editors may leave a UTF-8 BOM; neither serde_json nor the TOML
    // scan below would see the real first character with it in place.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
        if let Some(version) = value["version"].as_str() {
            return Some(version.to_string());
        }
    }
    toml_package_version(text)
}

/// The `[package]` table's `version` from a TOML file (e.g. Cargo.toml).
fn toml_package_version(text: &str) -> Option<String> {
    let mut in_package = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() == "version" {
            return Some(value.trim().trim_matches('"').to_string());
        }
    }
    None
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {    let mut entries: Vec<PathBuf> = match fs::read_dir(dir) {
        Ok(read) => read.filter_map(Result::ok).map(|e| e.path()).collect(),
        Err(e) => panic!("deploy: could not read payload directory {}: {e}", dir.display()),
    };
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_files(root, &path, out);
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
}

fn slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}
