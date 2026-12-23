//! D60: a request leaves from the host's own address only to the outside
//! services of a closed list, and to the operator's own services. Whoever
//! adds an HTTP client that uses no proxy finds it here; one more outside
//! service needs the owner's word (`docs/runbooks/proxies.md`, "What leaves
//! from the host's own address").

#![allow(clippy::unwrap_used)]

use std::path::Path;

/// The sources that build a client without a proxy for an outside service:
/// the closed list.
const OUTSIDE: [(&str, &str); 5] = [
    ("kage-api/src/jobs/webhook.rs", "webhooks"),
    ("kage-proxy/src/health/host_ip.rs", "the host's address"),
    ("kage-proxy/src/health/reputation.rs", "reputation lookups"),
    ("kage-proxy/src/provider/list_url.rs", "the provider's list"),
    ("kage-proxy/src/provider/webshare.rs", "the provider's API"),
];

/// The same for a service of the operator's own, at an address the operator
/// configures. (The database's driver is no HTTP client.)
const OWN: [(&str, &str); 2] = [
    ("kage-browser/src/client.rs", "the sidecars"),
    ("kage/src/telemetry.rs", "the trace collector"),
];

/// The sources that build a client which leaves through the forwarder or a
/// proxy it is given.
const PROXIED: [&str; 2] = ["kage-http/src/client.rs", "kage-http/src/plain.rs"];

/// The ways to build an HTTP client. A raw connection is none of them: the
/// test finds the client somebody adds, not every way out.
const BUILDS: [&str; 4] = [
    "Client::builder()",
    "Client::new()",
    "Client::default()",
    "ClientBuilder::new()",
];

fn sources(dir: &Path, found: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

#[test]
fn every_client_that_uses_no_proxy_is_on_the_closed_list() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    for entry in std::fs::read_dir(crates).unwrap() {
        sources(&entry.unwrap().path().join("src"), &mut files);
    }
    let mut direct = Vec::new();
    let mut proxied = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let name = file.strip_prefix(crates).unwrap();
        let name = name.to_str().unwrap().replace('\\', "/");
        let built: usize = BUILDS.iter().map(|way| text.matches(way).count()).sum();
        match text.matches(".no_proxy()").count() {
            0 if built == 0 => {}
            0 => proxied.push(name),
            without => {
                assert_eq!(
                    built, without,
                    "{name} builds a client with no word on its proxy"
                );
                // One receiver a file: a second client beside a known one
                // is another receiver until somebody says otherwise.
                assert_eq!(without, 1, "{name} builds a second direct client");
                direct.push(name);
            }
        }
    }
    direct.sort();
    proxied.sort();
    let mut known: Vec<&str> = OUTSIDE.iter().chain(&OWN).map(|(name, _)| *name).collect();
    known.sort_unstable();
    assert_eq!(direct, known);
    assert_eq!(proxied, PROXIED);
}
