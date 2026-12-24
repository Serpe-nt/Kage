//! `kage job list` (F40), as the real binary against a Postgres container:
//! every key's jobs or one key's, newest first and page by page, without a
//! page's address or a webhook in what it prints.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use chrono::{DateTime, Duration, SubsecRound, Utc};
use kage_core::domain::{ApiKey, Job, JobKind, JobOrigin, JobState, KeyLimits, Scope};
use kage_core::ids::{ApiKeyId, JobId};
use kage_store::Store;
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use tempfile::TempDir;
use testcontainers::ImageExt;
use testcontainers::runners::AsyncRunner;
use testcontainers_modules::postgres::Postgres;

const TOKEN: &str = "sidecar-token-77c1";
// 32 bytes as 64 hexadecimal characters.
const MASTER: &str = "0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e0b3e";

fn shipped_policies() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../policies")
}

/// The binary with an empty environment.
fn kage(env: &[(&str, &str)]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kage"));
    command.env_clear();
    if let Some(profile) = std::env::var_os("LLVM_PROFILE_FILE") {
        command.env("LLVM_PROFILE_FILE", profile);
    }
    command.envs(env.iter().copied());
    command
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn run(command: &mut Command) -> Output {
    command.output().expect("cannot run the kage binary")
}

#[track_caller]
fn ok(command: &mut Command) -> String {
    let output = run(command);
    assert!(
        output.status.success(),
        "{}\n{}",
        text(&output.stdout),
        text(&output.stderr)
    );
    text(&output.stdout)
}

fn key(name: &str) -> ApiKey {
    let id = ApiKeyId::new();
    let mut secret_hash = [0; 32];
    secret_hash[..16].copy_from_slice(id.as_uuid().as_bytes());
    ApiKey {
        id,
        name: name.to_owned(),
        secret_hash,
        scopes: BTreeSet::from([Scope::Jobs]),
        limits: KeyLimits {
            requests_per_minute: 60,
            max_concurrent: 4,
            daily_page_budget: None,
        },
        disabled_at: None,
        created_at: Utc::now().trunc_subsecs(6),
        last_used_at: None,
    }
}

fn job(key: &ApiKey, at: DateTime<Utc>) -> Job {
    Job {
        id: JobId::new(),
        api_key_id: key.id,
        kind: JobKind::Crawl,
        state: JobState::Queued,
        spec: json!({ "type": "crawl", "seeds": ["https://private.example/list"] }),
        idempotency_key: None,
        idempotency_hash: None,
        idempotency_until: None,
        origin: JobOrigin::Api,
        webhook_url: Some("https://hooks.example/T0PS3CR3T".to_owned()),
        webhook_secret: None,
        items_total: 5,
        items_succeeded: 2,
        items_failed: 1,
        items_cancelled: 0,
        lost_leases: 0,
        cancel_requested: false,
        error: None,
        deadline: None,
        paused_until: None,
        paused_reason: None,
        created_at: at,
        started_at: None,
        finished_at: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_jobs_of_every_key_or_of_one_are_listed_page_by_page() {
    let container = Postgres::default()
        .with_tag("17.11-trixie")
        .start()
        .await
        .expect("cannot start the Postgres test container; is Docker running?");
    let port = container.get_host_port_ipv4(5432).await.unwrap();
    let host = container.get_host().await.unwrap();
    let database_url = format!("postgres://postgres:postgres@{host}:{port}/postgres");
    let dir = TempDir::new().unwrap();
    let artifacts = dir.path().join("artifacts");
    let policies = shipped_policies();
    let env = [
        ("KAGE__DATABASE__URL", database_url.as_str()),
        ("KAGE__SIDECAR__TOKEN", TOKEN),
        ("KAGE__SECRETS__MASTER_KEY", MASTER),
        ("KAGE__POLICIES__DIR", policies.to_str().unwrap()),
        ("KAGE__ARTIFACTS__DIR", artifacts.to_str().unwrap()),
        ("RUST_LOG", "info"),
    ];
    ok(kage(&env).arg("migrate"));
    assert_eq!(ok(kage(&env).args(["job", "list"])).trim(), "no jobs");

    let pool = PgPoolOptions::new().connect(&database_url).await.unwrap();
    let store = Store::from_pool(pool.clone());
    let (one, two) = (key("project-a"), key("project-b"));
    let start = Utc::now().trunc_subsecs(6);
    let mut jobs = Vec::new();
    for owner in [&one, &two] {
        store.api_keys().insert(owner).await.unwrap();
    }
    for (owner, minute) in [(&one, 0), (&two, 1), (&one, 2)] {
        let mut job = job(owner, start + Duration::minutes(minute));
        if minute == 2 {
            job.state = JobState::Paused;
            job.paused_reason = Some("domain_paused".to_owned());
            job.paused_until = Some(start);
        }
        store.jobs().insert(&job).await.unwrap();
        jobs.push(job.id.to_string());
    }

    let table = ok(kage(&env).args(["job", "list"]));
    let lines: Vec<&str> = table.lines().collect();
    assert_eq!(lines.len(), 4, "{table}");
    assert!(lines[0].starts_with("ID "), "{table}");
    for (line, job) in lines[1..].iter().zip(jobs.iter().rev()) {
        assert!(line.starts_with(job), "newest first: {table}");
    }
    assert!(lines[1].contains("project-a") && lines[1].contains("domain_paused until "));
    assert!(lines[2].contains("project-b") && lines[2].contains(" 3/5 "));
    // The id, which `--key` takes: two keys may have one name.
    assert!(lines[1].contains(&one.id.to_string()), "{table}");
    assert!(lines[2].contains(&two.id.to_string()), "{table}");
    for hidden in ["private.example", "hooks.example", "T0PS3CR3T"] {
        assert!(!table.contains(hidden), "{table}");
    }

    // One key's, a page at a time.
    let owner = one.id.to_string();
    let page = |more: &[&str]| -> Value {
        let mut command = kage(&env);
        command.args(["job", "list", "--json", "--limit", "1", "--key", &owner]);
        serde_json::from_str(&ok(command.args(more))).unwrap()
    };
    let first = page(&[]);
    assert_eq!(first["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(first["jobs"][0]["id"], jobs[2]);
    assert_eq!(first["jobs"][0]["key_id"], owner);
    assert_eq!(first["jobs"][0]["paused"]["reason"], "domain_paused");
    assert_eq!(first["jobs"][0]["items"]["pending"], 2);
    let cursor = first["next_cursor"].as_str().unwrap();
    let second = page(&["--cursor", cursor]);
    assert_eq!(second["jobs"][0]["id"], jobs[0]);
    assert!(second["next_cursor"].is_null());
    let table = ok(kage(&env).args(["job", "list", "--limit", "1", "--key", &owner]));
    assert!(table.contains(&format!("--cursor {cursor}")), "{table}");

    // What is no key, no cursor and no page.
    let nobody = ApiKeyId::new().to_string();
    for (args, said) in [
        (["--key", nobody.as_str()], "there is no API key"),
        (["--cursor", "7"], "next_cursor"),
        (["--limit", "0"], "0"),
    ] {
        let refused = run(kage(&env).args(["job", "list"]).args(args));
        assert!(!refused.status.success(), "{args:?}");
        assert!(text(&refused.stderr).contains(said), "{args:?}");
    }
    pool.close().await;
}
