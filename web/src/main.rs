use std::{env, fs, path::Path, process::Command};

use anyhow::{Context, Result, ensure};

fn main() -> Result<()> {
    let web = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = web.parent().context("missing workspace root")?;
    let dist = root.join("dist");
    let status = Command::new(env!("CARGO"))
        .current_dir(root)
        .args([
            "rustc",
            "--locked",
            "--lib",
            "--crate-type",
            "cdylib",
            "--profile",
            "wasm",
            "--target",
            "wasm32-unknown-unknown",
            "--target-dir",
            "target",
        ])
        .status()?;
    ensure!(status.success(), "could not build the search module");

    let module = root
        .join("target")
        .join("wasm32-unknown-unknown")
        .join("wasm")
        .join("lobsters_search.wasm");
    fs::create_dir_all(&dist)?;
    wasm_bindgen_cli_support::Bindgen::new()
        .input_path(module)
        .out_name("search")
        .web(true)?
        .typescript(false)
        .generate(&dist)?;
    for name in ["index.html", "worker.js"] {
        fs::copy(web.join(name), dist.join(name))?;
    }
    println!("Built {} (index is generated separately)", dist.display());
    Ok(())
}
