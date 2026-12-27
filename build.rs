//! Builds the web page into the program, so it needs no files beside it at run time.

use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::{env, fs};

use sha2::{Digest, Sha256};

const PAGE: &str = "assets";

fn main() {
    println!("cargo:rerun-if-changed={PAGE}");
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join(PAGE);
    if !root.join("app/cruncharr_bg.wasm").exists() {
        println!("cargo:warning=The web page is missing. Build it with scripts/build-ui.sh.");
    }
    let mut files = Vec::new();
    collect(&root, &mut files);
    files.sort();

    let mut table = String::from("pub static ASSETS: &[Asset] = &[\n");
    for file in files {
        let path = file
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let hash = Sha256::digest(fs::read(&file).unwrap());
        let tag: String = hash[..12]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        writeln!(
            table,
            "Asset {{ path: {path:?}, tag: \"\\\"{tag}\\\"\", content: include_bytes!({file:?}) }},"
        )
        .unwrap();
    }
    table.push_str("];\n");
    let output = Path::new(&env::var_os("OUT_DIR").unwrap()).join("assets.rs");
    fs::write(output, table).unwrap();

    println!("cargo:rerun-if-env-changed=SOURCE_REVISION");
    let revision = env::var("SOURCE_REVISION")
        .ok()
        .filter(|revision| !revision.is_empty());
    let suffix = revision
        .map(|revision| format!("+{revision}"))
        .unwrap_or_default();
    println!(
        "cargo:rustc-env=CRUNCHARR_VERSION={}{suffix}",
        env!("CARGO_PKG_VERSION")
    );
}

fn collect(folder: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, files);
        } else {
            files.push(path);
        }
    }
}
