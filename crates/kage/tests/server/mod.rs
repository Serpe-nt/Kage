//! A `kage serve` of a test, on ports of its own.
//!
//! A port seen free may be another process's by the time the server binds
//! it (F294). The server is then started once more on other ports, and a
//! server that ended for any other reason fails the test at once with what
//! it said (the way `proxy_cli.rs` has done it since #142).

use std::net::TcpListener;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// Makes the command of the binary with an empty environment plus `env`.
type Kage = fn(&[(&str, &str)]) -> Command;

/// A `kage serve` that is killed when the test ends, pass or fail.
pub(crate) struct Server {
    /// Where the API listens. Read it once the server answers: a server
    /// that was started again listens elsewhere.
    pub(crate) address: String,
    child: Child,
    kage: Kage,
    env: Vec<(String, String)>,
    /// What it printed, on either stream.
    printed: tempfile::NamedTempFile,
    /// Whether it was started again because a port was taken.
    again: bool,
}

impl Server {
    /// Starts the server on ports that were free a moment ago.
    pub(crate) fn start(kage: Kage, env: &[(&str, &str)]) -> Self {
        Self::start_on(kage, env, free_address())
    }

    /// Starts the server with its API on `address`.
    pub(crate) fn start_on(kage: Kage, env: &[(&str, &str)], address: String) -> Self {
        let printed = tempfile::NamedTempFile::new().unwrap();
        // However quiet the test wants it, it says when it listens.
        let level = env
            .iter()
            .find_map(|(name, level)| (*name == "RUST_LOG").then_some(*level))
            .unwrap_or("info");
        let child = kage(env)
            .env("RUST_LOG", format!("{level},kage::serve=info"))
            .env("KAGE__FORWARDER__BIND", free_address())
            .args(["serve", "--bind", &address])
            .stdout(printed.as_file().try_clone().unwrap())
            .stderr(printed.as_file().try_clone().unwrap())
            .spawn()
            .unwrap();
        Self {
            address,
            child,
            kage,
            env: env
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
            printed,
            again: false,
        }
    }

    /// Whether it answers `/healthz` now.
    pub(crate) fn healthy(&self) -> bool {
        (self.kage)(&[])
            .args(["healthcheck", "--addr", &self.address])
            .output()
            .expect("cannot run the kage binary")
            .status
            .success()
    }

    /// Waits until this server listens and answers `/healthz`. The answer
    /// alone could be another server's, on a port it took before this one
    /// came to bind it.
    pub(crate) fn until_healthy(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            self.must_run();
            if self.printed().contains("kage listening") && self.healthy() {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the server does not answer /healthz; it said:\n{}",
                self.last_lines()
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// What it printed so far.
    fn printed(&self) -> String {
        let printed = std::fs::read(self.printed.path()).unwrap();
        String::from_utf8_lossy(&printed).into_owned()
    }

    /// The last lines it printed.
    fn last_lines(&self) -> String {
        let printed = self.printed();
        let lines: Vec<&str> = printed.lines().collect();
        lines[lines.len().saturating_sub(20)..].join("\n")
    }

    /// Fails the test if the server has ended, or starts it once more, on
    /// other ports, if it ended because one was taken.
    fn must_run(&mut self) {
        let Some(status) = self.child.try_wait().unwrap() else {
            return;
        };
        let said = self.last_lines();
        let taken = said.contains("failed to bind") || said.contains("cannot bind the forwarder");
        assert!(
            taken && !self.again,
            "kage serve ended by itself ({status}):\n{said}"
        );
        let env = std::mem::take(&mut self.env);
        let env: Vec<(&str, &str)> = env
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        *self = Self::start(self.kage, &env);
        self.again = true;
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A loopback address whose port was free a moment ago.
fn free_address() -> String {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string()
}
