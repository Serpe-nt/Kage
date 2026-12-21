//! The check of the derived BoringSSL tree (ADR 0022), a module of the build
//! script; `tests/boringssl_tree.rs` tests it.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{fs, io};

use sha2::{Digest, Sha256};

const SOURCE_PATH: &str = "BORING_BSSL_SOURCE_PATH";
const ASSUME_PATCHED: &str = "BORING_BSSL_ASSUME_PATCHED";
const DERIVE: &str = "run scripts/boringssl-source.sh (ADR 0022)";

/// The script that derives the tree, and Kage's patches in byte order of
/// their names: the files whose hash names the tree.
pub(crate) fn recipe(workspace: &Path) -> io::Result<Vec<PathBuf>> {
    let mut patches: Vec<PathBuf> = fs::read_dir(workspace.join("patches/boringssl"))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()?;
    patches.retain(|path| {
        path.extension()
            .is_some_and(|extension| extension == "patch")
    });
    patches.sort();
    patches.insert(0, workspace.join("scripts/boringssl-source.sh"));
    Ok(patches)
}

/// The variables that would make btls-sys 0.5.6 build or link something else
/// than what the plain [`SOURCE_PATH`] names (its `build/config.rs`): a
/// prebuilt library, and every form of a name it reads before the plain one.
pub(crate) fn overrides(target: &str) -> Vec<String> {
    let mut names = Vec::new();
    for name in ["BORING_BSSL_PATH", "BORING_BSSL_INCLUDE_PATH"] {
        names.push(name.to_owned());
    }
    for name in [
        "BORING_BSSL_PATH",
        "BORING_BSSL_INCLUDE_PATH",
        SOURCE_PATH,
        ASSUME_PATCHED,
    ] {
        names.push(format!("{name}_{target}"));
        names.push(format!("{name}_{}", target.replace('-', "_")));
        names.push(format!("HOST_{name}"));
        names.push(format!("TARGET_{name}"));
    }
    names
}

/// Refuses a BoringSSL other than the tree `scripts/boringssl-source.sh`
/// derives now: a variable that overrides it, none named, one btls-sys would
/// patch again, one of another btls-sys, script or patches, or one whose
/// stamp says so. `var` reads the environment.
pub(crate) fn check(
    workspace: &Path,
    target: &str,
    var: impl Fn(&str) -> Option<OsString>,
) -> Result<(), String> {
    if let Some(name) = overrides(target).iter().find(|name| var(name).is_some()) {
        return Err(format!(
            "{name} is set: btls-sys would not build the BoringSSL Kage derives (ADR 0022)"
        ));
    }
    let source = var(SOURCE_PATH).map(PathBuf::from).ok_or(format!(
        "{SOURCE_PATH} is not set: btls-sys would build stock BoringSSL; {DERIVE}"
    ))?;
    if var(ASSUME_PATCHED).is_none_or(|value| value != "1") {
        return Err(format!(
            "{ASSUME_PATCHED} must be 1: btls-sys would patch the derived tree again"
        ));
    }

    let read = |path: &Path| fs::read(path).map_err(|error| format!("{}: {error}", path.display()));
    let lock = String::from_utf8_lossy(&read(&workspace.join("Cargo.lock"))?).into_owned();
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

    let mut hasher = Sha256::new();
    for file in recipe(workspace).map_err(|error| format!("patches/boringssl: {error}"))? {
        hasher.update(read(&file)?);
    }
    let hash = hasher
        .finalize()
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        });

    let expected = format!("btls-sys-{version}-{}", &hash[..16]);
    if source.file_name().and_then(|name| name.to_str()) != Some(expected.as_str()) {
        return Err(format!(
            "{SOURCE_PATH} is {}, but the current btls-sys, script and patches derive {expected}: \
             {DERIVE} and set that directory in .cargo/config.toml",
            source.display()
        ));
    }
    let stamp = fs::read_to_string(source.join(".kage-stamp")).unwrap_or_default();
    if stamp.trim_end() != format!("btls-sys {version} {checksum} recipe {hash}") {
        return Err(format!(
            "{} is missing or stale: {DERIVE}",
            source.display()
        ));
    }
    Ok(())
}
