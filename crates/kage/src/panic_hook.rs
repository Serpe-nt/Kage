//! A panic is one line of the log (spec §20): an `ERROR` line with the place
//! it happened at and the thread, and of its text the length only. A panic's
//! text is made of what the code had at hand, and nobody chose it for a log.
//!
//! The hook only writes. What a panic ends, a task, a request's handler or
//! the process, it ends as it does without the hook.

use std::io::Write as _;
use std::panic::PanicHookInfo;

use chrono::{SecondsFormat, Utc};

/// Puts the hook in place of Rust's own, for every thread of the process.
pub(crate) fn install() {
    std::panic::set_hook(Box::new(write_line));
}

/// Writes the line of one panic. It must not panic: a panic in the hook
/// aborts the process.
fn write_line(info: &PanicHookInfo<'_>) {
    let current = std::thread::current();
    let thread = current.name().unwrap_or("unnamed");
    let (file, line, column) = info.location().map_or(("unknown", 0, 0), |place| {
        (place.file(), place.line(), place.column())
    });
    let payload_bytes = info.payload_as_str().map_or(0, str::len);
    if tracing::enabled!(tracing::Level::ERROR) {
        tracing::error!(
            thread,
            file,
            line,
            payload_bytes,
            "panicked at {file}:{line}:{column}"
        );
        return;
    }
    // No subscriber yet, or a `RUST_LOG` that names other crates only: the
    // same line on standard error, where Rust writes a panic.
    let said = serde_json::json!({
        "timestamp": Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true),
        "level": "ERROR",
        "fields": {
            "message": format!("panicked at {file}:{line}:{column}"),
            "thread": thread,
            "file": file,
            "line": line,
            "payload_bytes": payload_bytes,
        },
        "target": module_path!(),
    });
    // Whole at once, so that no other line comes between its parts. Where
    // standard error is closed there is nobody to tell.
    let _ = std::io::stderr().write_all(format!("{said}\n").as_bytes());
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use kage_core::config::TelemetryConfig;
    use serde_json::Value;

    /// What the process of [`a_process_that_panics`] does, by this variable:
    /// `early` panics before the log subscriber is there. A hook is the
    /// whole process's, so the tests beside these must not have it.
    const CHILD: &str = "KAGE_TEST_PANIC";

    /// The panic's text, of which the log gets the length.
    const TEXT: &str = "no reading of https://shop.example/page?q=leftout";

    /// Not a test of its own: the process [`panics`] starts.
    #[test]
    fn a_process_that_panics() {
        let Ok(when) = std::env::var(CHILD) else {
            return;
        };
        super::install();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _inside = runtime.enter();
        let _telemetry = (when != "early")
            .then(|| crate::telemetry::install(false, &TelemetryConfig::default()).unwrap());
        let span = tracing::error_span!("attempt", request = "r-1");
        let caught = span.in_scope(|| std::panic::catch_unwind::<_, ()>(|| panic!("{TEXT}")));
        // The panic is what it was for whoever catches it, and the process
        // goes on.
        let payload = caught.unwrap_err();
        assert_eq!(payload.downcast_ref::<String>().unwrap(), TEXT);
        println!("\nwent on");
    }

    /// Runs a process that panics; its lines about the panic on standard
    /// output and on standard error.
    fn panics(when: &str, rust_log: &str) -> [Vec<Value>; 2] {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "panic_hook::tests::a_process_that_panics",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, when)
            .env("RUST_LOG", rust_log)
            .output()
            .unwrap();
        let [stdout, stderr] =
            [output.stdout, output.stderr].map(|bytes| String::from_utf8(bytes).unwrap());
        assert!(output.status.success(), "{stdout}\n{stderr}");
        assert!(stdout.contains("\nwent on\n"), "{stdout}\n{stderr}");
        for said in [&stdout, &stderr] {
            assert!(!said.contains("leftout"), "{said}");
        }
        [stdout, stderr].map(|said| {
            said.lines()
                .filter(|line| line.contains("panicked at"))
                // The test runner's own words may stand before the line.
                .map(|line| serde_json::from_str(&line[line.find('{').unwrap()..]).unwrap())
                .collect()
        })
    }

    fn assert_the_line(line: &Value) {
        assert_eq!(line["level"], "ERROR", "{line}");
        assert_eq!(line["target"], "kage::panic_hook", "{line}");
        assert!(line["timestamp"].is_string(), "{line}");
        let fields = &line["fields"];
        let file = fields["file"].as_str().unwrap();
        assert!(file.ends_with("panic_hook.rs"), "{line}");
        let place = format!("panicked at {file}:{}:", fields["line"]);
        assert!(
            fields["message"].as_str().unwrap().starts_with(&place),
            "{line}"
        );
        assert!(fields["thread"].is_string(), "{line}");
        assert_eq!(fields["payload_bytes"], TEXT.len(), "{line}");
    }

    #[test]
    fn a_panic_is_a_line_of_the_log_without_its_text() {
        let [stdout, stderr] = panics("logged", "info");
        assert!(stderr.is_empty(), "{stderr:?}");
        assert_eq!(stdout.len(), 1, "{stdout:?}");
        assert_the_line(&stdout[0]);
        // It names the work it happened in, as every line does.
        assert_eq!(stdout[0]["span"]["request"], "r-1");
        assert!(stdout[0]["trace_id"].is_string(), "{}", stdout[0]);
    }

    #[test]
    fn a_panic_the_log_does_not_take_is_the_same_line_on_standard_error() {
        // Before the subscriber is there, and past a filter without this crate.
        for (when, rust_log) in [("early", "info"), ("logged", "kage_store=debug")] {
            let [stdout, stderr] = panics(when, rust_log);
            assert!(stdout.is_empty(), "{when}: {stdout:?}");
            assert_eq!(stderr.len(), 1, "{when}: {stderr:?}");
            assert_the_line(&stderr[0]);
        }
    }
}
