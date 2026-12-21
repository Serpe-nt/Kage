//! The build script's check of the BoringSSL tree (ADR 0022): it takes the
//! derived tree and nothing else.

#![allow(clippy::unwrap_used)]

#[path = "../build/boringssl.rs"]
mod boringssl;

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

const TARGET: &str = "x86_64-unknown-linux-gnu";
const SOURCE: &str = "BORING_BSSL_SOURCE_PATH";
const PATCHED: &str = "BORING_BSSL_ASSUME_PATCHED";

/// A workspace with a script, two patches and the tree they derive.
struct Workspace {
    root: PathBuf,
    env: HashMap<String, OsString>,
}

impl Workspace {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("boringssl-{name}"));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("patches/boringssl")).unwrap();
        fs::create_dir_all(root.join("scripts")).unwrap();
        fs::write(root.join("scripts/boringssl-source.sh"), "script\n").unwrap();
        fs::write(root.join("patches/boringssl/b.patch"), "b\n").unwrap();
        fs::write(root.join("patches/boringssl/a.patch"), "a\n").unwrap();
        fs::write(root.join("patches/boringssl/README"), "no patch\n").unwrap();
        fs::write(
            root.join("Cargo.lock"),
            "[[package]]\nname = \"btls\"\nversion = \"9.9.9\"\nchecksum = \"ff\"\n\n\
             [[package]]\nname = \"btls-sys\"\nversion = \"0.5.6\"\nchecksum = \"abc\"\n",
        )
        .unwrap();
        let mut hash = String::new();
        for byte in Sha256::digest("script\na\nb\n") {
            write!(hash, "{byte:02x}").unwrap();
        }
        let tree = root.join(format!(".boringssl/btls-sys-0.5.6-{}", &hash[..16]));
        fs::create_dir_all(&tree).unwrap();
        fs::write(
            tree.join(".kage-stamp"),
            format!("btls-sys 0.5.6 abc recipe {hash}\n"),
        )
        .unwrap();
        let env = HashMap::from([
            (SOURCE.to_owned(), tree.into_os_string()),
            (PATCHED.to_owned(), "1".into()),
        ]);
        Self { root, env }
    }

    fn check(&self) -> Result<(), String> {
        boringssl::check(&self.root, TARGET, |name| self.env.get(name).cloned())
    }

    /// The check fails and says `why`.
    fn refused(&self, why: &str) {
        let error = self.check().unwrap_err();
        assert!(error.contains(why), "{error}");
    }

    fn stamp(&self) -> PathBuf {
        Path::new(&self.env[SOURCE]).join(".kage-stamp")
    }
}

#[test]
fn the_derived_tree_is_taken() {
    assert_eq!(Workspace::new("taken").check(), Ok(()));
}

#[test]
fn a_missing_or_stale_tree_is_refused() {
    let workspace = Workspace::new("stale");
    fs::write(workspace.stamp(), "btls-sys 0.5.6 abc recipe 00\n").unwrap();
    workspace.refused("missing or stale");
    fs::remove_dir_all(workspace.root.join(".boringssl")).unwrap();
    workspace.refused("missing or stale");
}

#[test]
fn a_changed_script_patch_or_btls_sys_needs_another_tree() {
    for (name, file, content) in [
        ("script", "scripts/boringssl-source.sh", "other\n"),
        ("patch", "patches/boringssl/a.patch", "other\n"),
        ("new-patch", "patches/boringssl/c.patch", "c\n"),
        (
            "version",
            "Cargo.lock",
            "name = \"btls-sys\"\nversion = \"0.5.7\"\nchecksum = \"abc\"\n",
        ),
    ] {
        let workspace = Workspace::new(name);
        fs::write(workspace.root.join(file), content).unwrap();
        workspace.refused("derive btls-sys-0.5.");
    }
    // The same version with another checksum keeps the name, not the stamp.
    let workspace = Workspace::new("checksum");
    fs::write(
        workspace.root.join("Cargo.lock"),
        "name = \"btls-sys\"\nversion = \"0.5.6\"\nchecksum = \"def\"\n",
    )
    .unwrap();
    workspace.refused("missing or stale");
}

#[test]
fn an_environment_that_builds_another_boringssl_is_refused() {
    let mut workspace = Workspace::new("unset");
    workspace.env.remove(SOURCE);
    workspace.refused("BORING_BSSL_SOURCE_PATH is not set");

    let mut workspace = Workspace::new("patched-again");
    workspace.env.insert(PATCHED.to_owned(), "0".into());
    workspace.refused("must be 1");
    workspace.env.remove(PATCHED);
    workspace.refused("must be 1");

    for name in [
        "BORING_BSSL_PATH",
        "BORING_BSSL_INCLUDE_PATH",
        "HOST_BORING_BSSL_PATH",
        "TARGET_BORING_BSSL_SOURCE_PATH",
        "BORING_BSSL_SOURCE_PATH_x86_64-unknown-linux-gnu",
        "BORING_BSSL_ASSUME_PATCHED_x86_64_unknown_linux_gnu",
    ] {
        let mut workspace = Workspace::new("override");
        workspace.env.insert(name.to_owned(), "/elsewhere".into());
        workspace.refused(&format!("{name} is set"));
    }
}
