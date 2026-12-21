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
//! named after the patches' hash and carries a stamp of what it was derived
//! from.

// A build script talks to cargo through stdout.
#![allow(clippy::print_stdout)]

use std::error::Error;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs};

use sha2::{Digest, Sha256};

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

/// Refuses a BoringSSL tree other than the one `scripts/boringssl-source.sh`
/// derives now: none named, one btls-sys would patch again, one of another
/// btls-sys or other patches, or one whose stamp says so.
fn check_boringssl(workspace: &Path) -> Result<(), Box<dyn Error>> {
    const DERIVE: &str = "run scripts/boringssl-source.sh (ADR 0022)";
    println!("cargo:rerun-if-env-changed=BORING_BSSL_SOURCE_PATH");
    println!("cargo:rerun-if-env-changed=BORING_BSSL_ASSUME_PATCHED");
    let lockfile = workspace.join("Cargo.lock");
    let patches_dir = workspace.join("patches/boringssl");
    println!("cargo:rerun-if-changed={}", lockfile.display());
    println!("cargo:rerun-if-changed={}", patches_dir.display());

    let source = env::var_os("BORING_BSSL_SOURCE_PATH")
        .map(PathBuf::from)
        .ok_or(format!(
            "BORING_BSSL_SOURCE_PATH is not set: btls-sys would build stock BoringSSL; {DERIVE}"
        ))?;
    if env::var("BORING_BSSL_ASSUME_PATCHED").as_deref() != Ok("1") {
        return Err(
            "BORING_BSSL_ASSUME_PATCHED must be 1: btls-sys would patch the derived tree again"
                .into(),
        );
    }

    let lock = fs::read_to_string(&lockfile)?;
    let field = |name: &str| {
        lock.split("\n\n")
            .find(|package| package.lines().any(|line| line == "name = \"btls-sys\""))
            .and_then(|package| {
                package.lines().find_map(|line| {
                    line.strip_prefix(name)
                        .and_then(|rest| rest.strip_prefix(" = \""))
                        .and_then(|rest| rest.strip_suffix('"'))
                        .map(str::to_owned)
                })
            })
            .ok_or(format!("Cargo.lock names no btls-sys {name}"))
    };
    let (version, checksum) = (field("version")?, field("checksum")?);

    // Kage's patches in the order the script applies them (their names).
    let mut patches: Vec<PathBuf> = fs::read_dir(&patches_dir)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()?;
    patches.retain(|path| {
        path.extension()
            .is_some_and(|extension| extension == "patch")
    });
    patches.sort();
    let mut hasher = Sha256::new();
    for patch in &patches {
        hasher.update(fs::read(patch)?);
    }
    let hash: String = hasher
        .finalize()
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        });

    let expected = format!("btls-sys-{version}-{}", &hash[..16]);
    if source.file_name().and_then(|name| name.to_str()) != Some(expected.as_str()) {
        return Err(format!(
            "BORING_BSSL_SOURCE_PATH is {}, but the current btls-sys and patches derive {expected}: \
             {DERIVE} and set that directory in .cargo/config.toml",
            source.display()
        )
        .into());
    }
    let stamp_path = source.join(".kage-stamp");
    println!("cargo:rerun-if-changed={}", stamp_path.display());
    let stamp = fs::read_to_string(&stamp_path).unwrap_or_default();
    if stamp.trim_end() != format!("btls-sys {version} {checksum} patches {hash}") {
        return Err(format!("{} is missing or stale: {DERIVE}", source.display()).into());
    }
    Ok(())
}
