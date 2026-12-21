//! Embeds the fingerprint fixtures of the http path into the crate.
//!
//! `tests/fixtures/fingerprints/<profile>-<os>.json` holds what each mapped
//! emulation profile must look like on the wire. The self-test compares
//! against these values at run time (`kage selftest http`), in an image
//! that has no repository, so they are compiled in. The captures of the
//! real browsers (`browser/<engine>-<major>.json`) are compiled in as well:
//! they are what a browser persona must show the echo. `plain.json`, the
//! plain client of level 0, is no profile's and is not embedded: its test
//! reads it.
//!
//! It also refuses a build whose BoringSSL is not the tree
//! `scripts/boringssl-source.sh` derives from the lockfile's btls-sys and
//! Kage's patches (ADR 0022): btls-sys builds what `BORING_BSSL_SOURCE_PATH`
//! names and sees a change only in that variable, so the tree's directory is
//! named after the hash of the script and the patches, and carries a stamp of
//! what it was derived from (`build/boringssl.rs`).

// A build script talks to cargo through stdout.
#![allow(clippy::print_stdout)]

use std::error::Error;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs};

#[path = "build/boringssl.rs"]
mod boringssl;

fn main() -> Result<(), Box<dyn Error>> {
    check_boringssl(&Path::new(&env::var("CARGO_MANIFEST_DIR")?).join("../.."))?;
    let fixtures =
        Path::new(&env::var("CARGO_MANIFEST_DIR")?).join("../../tests/fixtures/fingerprints");
    println!("cargo:rerun-if-changed={}", fixtures.display());

    let mut files: Vec<PathBuf> = Vec::new();
    // Without the directory (a build from the crate alone) nothing is
    // embedded and the self-test reports that it has nothing to compare
    // with.
    if let Ok(entries) = fs::read_dir(&fixtures) {
        for entry in entries {
            let path = entry?.path();
            if path.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension == "json")
                && path.file_stem().is_some_and(|stem| stem != "plain")
            {
                files.push(path.canonicalize()?);
            }
        }
    }
    files.sort();

    let mut code = String::from(
        "/// The fingerprint fixtures: file stem and content.\n\
         pub(crate) const FIXTURES: &[(&str, &str)] = &[\n",
    );
    for path in &files {
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or("a fixture file name is not UTF-8")?;
        let path = path.to_str().ok_or("a fixture path is not UTF-8")?;
        writeln!(code, "    ({stem:?}, include_str!({path:?})),")?;
    }
    code.push_str("];\n");

    let mut captures: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(fixtures.join("browser")) {
        for entry in entries {
            let path = entry?.path();
            if path.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension == "json")
            {
                captures.push(path.canonicalize()?);
            }
        }
    }
    captures.sort();
    code.push_str(
        "/// The browser captures: file stem and content.\n\
         pub(crate) const BROWSER_CAPTURES: &[(&str, &str)] = &[\n",
    );
    for path in &captures {
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or("a capture file name is not UTF-8")?;
        let path = path.to_str().ok_or("a capture path is not UTF-8")?;
        writeln!(code, "    ({stem:?}, include_str!({path:?})),")?;
    }
    code.push_str("];\n");
    fs::write(
        Path::new(&env::var("OUT_DIR")?).join("fingerprints.rs"),
        code,
    )?;
    Ok(())
}

/// Refuses a build of another BoringSSL than the derived tree, and runs the
/// build script again when anything the check reads changes.
fn check_boringssl(workspace: &Path) -> Result<(), Box<dyn Error>> {
    println!(
        "cargo:rerun-if-changed={}",
        workspace.join("Cargo.lock").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        workspace.join("patches/boringssl").display()
    );
    for file in boringssl::recipe(workspace)? {
        println!("cargo:rerun-if-changed={}", file.display());
    }
    if let Some(tree) = env::var_os("BORING_BSSL_SOURCE_PATH") {
        println!(
            "cargo:rerun-if-changed={}",
            Path::new(&tree).join(".kage-stamp").display()
        );
    }
    boringssl::check(workspace, &env::var("TARGET")?, |name| {
        println!("cargo:rerun-if-env-changed={name}");
        env::var_os(name)
    })?;
    Ok(())
}
