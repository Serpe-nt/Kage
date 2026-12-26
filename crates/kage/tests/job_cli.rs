//! `kage job`, as the real binary against a Postgres container. `list` (F40):
//! every key's jobs or one key's, newest first and page by page, without a
//! page's address or a webhook in what it prints. `end-flows` (F388): what it
//! ends of a restored backup, and what it leaves.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use jiff::{SignedDuration, Timestamp};
use kage_core::domain::{
    ApiKey, Job, JobItem, JobItemState, JobKind, JobOrigin, JobState, KeyLimits, Level,
    RequestRecord, Scope,
};
use kage_core::ids::{ApiKeyId, JobId, JobItemId, RequestId};
use kage_store::repo::Lease;
use kage_store::{ServerLock, Store};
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
        created_at: kage_core::duration::whole_micros(Timestamp::now()),
        last_used_at: None,
    }
}

fn job(key: &ApiKey, at: Timestamp) -> Job {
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

/// A flow of one step after its first page, taken up by a server that the
/// backup says still holds it, with the item of that step and the last one.
async fn flow(store: &Store, key: &ApiKey, step: Value) -> (Job, [JobItem; 2]) {
    let at = kage_core::duration::whole_micros(Timestamp::now());
    let flow = Job {
        kind: JobKind::Flow,
        spec: json!({
            "type": "flow",
            "level": 3,
            "actions": [{ "action": "goto", "url": "https://shop.example/" }, step],
        }),
        items_total: 2,
        items_succeeded: 0,
        items_failed: 0,
        ..job(key, at)
    };
    let item = |seq, last: bool| JobItem {
        id: JobItemId::new(),
        job_id: flow.id,
        seq,
        state: JobItemState::Queued,
        input: json!({ "final": last }),
        site: None,
        request_id: None,
        outcome: None,
        output: None,
        error: None,
        not_before: None,
        claims: 0,
        created_at: at,
        started_at: None,
        finished_at: None,
    };
    let items = [item(0, false), item(1, true)];
    store.jobs().create(&flow, &items, at).await.unwrap();
    let lease = Lease::new(flow.id, uuid::Uuid::now_v7());
    let jobs = store.jobs();
    let held = jobs.take(lease, at, at + SignedDuration::from_hours(1));
    held.await.unwrap();
    let request = RequestRecord {
        id: RequestId::new(),
        api_key_id: Some(key.id),
        job_id: Some(flow.id),
        session_id: None,
        url: "https://shop.example/".to_owned(),
        method: "GET".to_owned(),
        domain: "shop.example".to_owned(),
        level: Level::Human,
        spec: flow.spec.clone(),
        created_at: at,
        finished_at: None,
        outcome: None,
    };
    store.requests().insert(&request).await.unwrap();
    let begun = store.job_items();
    begun
        .start(lease, items[0].id, Some(request.id), at)
        .await
        .unwrap();
    (flow, items)
}

/// F388: nobody knows whether a flow of a restored backup had acted after
/// the backup was taken: one that can act ends, and says why.
#[tokio::test(flavor = "multi_thread")]
async fn the_flows_of_a_restored_backup_that_can_act_are_ended_and_no_others() {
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
    let pool = PgPoolOptions::new().connect(&database_url).await.unwrap();
    let store = Store::from_pool(pool.clone());
    let owner = key("project-a");
    store.api_keys().insert(&owner).await.unwrap();
    let click = json!({ "action": "click", "selector": "#order" });
    let (acts, _) = flow(&store, &owner, click.clone()).await;
    let scroll = json!({ "action": "scroll", "depth": 0.5 });
    let (reads, _) = flow(&store, &owner, scroll).await;
    let crawl = job(&owner, kage_core::duration::whole_micros(Timestamp::now()));
    store.jobs().insert(&crawl).await.unwrap();
    // One that was over, and whose items were not written, is not run again.
    let (over, items) = flow(&store, &owner, click).await;
    let open = store.job_items().open(over.id).await.unwrap();
    let request = open[0].request_id.unwrap();
    sqlx::query(
        "INSERT INTO results (id, request_id, outcome, headers, redirects, artifacts, cached,
                              created_at, truncated)
         VALUES ($1, $2, 'ok', '[]', '{}', '[]', false, now(), false)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(request.as_uuid())
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(open.len(), items.len());

    // Not beside a server, and nothing yet of a dry run.
    let server = ServerLock::take(&store).await.unwrap().unwrap();
    let refused = run(kage(&env).args(["job", "end-flows"]));
    assert!(!refused.status.success());
    assert!(text(&refused.stderr).contains("a kage server is running"));
    server.release().await.unwrap();
    let dry = ok(kage(&env).args(["job", "end-flows", "--dry-run"]));
    assert_eq!(
        dry.trim(),
        format!("would end 1 open flow that can act\n{}", acts.id)
    );
    let left = store.jobs().get(acts.id).await.unwrap().unwrap();
    assert_eq!(left.state, JobState::Running);

    let ended = ok(kage(&env).args(["job", "end-flows", "--json"]));
    let ended: Value = serde_json::from_str(&ended).unwrap();
    assert_eq!(ended, json!({ "dry_run": false, "jobs": [acts.id] }));

    let job = store.jobs().get(acts.id).await.unwrap().unwrap();
    assert_eq!(job.state, JobState::Failed);
    assert_eq!(job.error.as_deref(), Some("backup_restored"));
    assert_eq!((job.items_failed, job.items_pending()), (2, 0));
    let items = store.job_items().list(acts.id, None, 10).await.unwrap();
    for item in &items {
        assert_eq!(item.state, JobItemState::Failed);
        assert_eq!(item.error.as_deref(), Some("backup_restored"));
    }
    // The last item is the flow's own request, whose result says why.
    assert_eq!(items[0].request_id, None);
    let request = items[1].request_id.unwrap();
    let result = store.results().get_by_request(request).await.unwrap();
    assert_eq!(result.unwrap().reason.as_deref(), Some("backup_restored"));
    let told: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM webhook_deliveries WHERE job_id = $1 AND event = 'job.failed'",
    )
    .bind(acts.id.as_uuid())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(told, 1);
    let audited: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit_events WHERE action = 'jobs.end_flows'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(audited, 1);

    // The others are as they were, and a second run finds nothing.
    for other in [&reads, &over, &crawl] {
        let left = store.jobs().get(other.id).await.unwrap().unwrap();
        assert_eq!(left.finished_at, None);
        assert_eq!(left.items_pending(), other.items_pending());
    }
    let again = ok(kage(&env).args(["job", "end-flows"]));
    assert_eq!(again.trim(), "ended 0 open flows that can act");
    pool.close().await;
}

/// F592: the store fails at the second of two flows, once between its items and
/// the job, once between its request's result and its items. The first is
/// named all the same, and the next run ends the second for the same reason.
#[tokio::test(flavor = "multi_thread")]
async fn flows_that_were_ended_before_the_store_failed_are_named() {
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
    let pool = PgPoolOptions::new().connect(&database_url).await.unwrap();
    let store = Store::from_pool(pool.clone());
    let owner = key("project-a");
    store.api_keys().insert(&owner).await.unwrap();
    sqlx::raw_sql(
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 'refused'; END $$",
    )
    .execute(&pool)
    .await
    .unwrap();

    for (table, job) in [("jobs", "id"), ("job_items", "job_id")] {
        let click = json!({ "action": "click", "selector": "#order" });
        // Taken in the order they were made.
        let (first, _) = flow(&store, &owner, click.clone()).await;
        let (second, _) = flow(&store, &owner, click).await;
        let refusal = format!(
            "CREATE TRIGGER refuse BEFORE UPDATE ON {table} FOR EACH ROW
             WHEN (NEW.{job} = '{}' AND NEW.finished_at IS NOT NULL) EXECUTE FUNCTION refuse()",
            second.id
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(refusal))
            .execute(&pool)
            .await
            .unwrap();

        let cut = run(kage(&env).args(["job", "end-flows"]));
        assert!(!cut.status.success(), "{table}");
        let said = text(&cut.stdout);
        let named = format!("ended 1 open flow that can act\n{}", first.id);
        assert_eq!(said.trim(), named, "{table}");
        assert!(text(&cut.stderr).contains("another run ends the rest"));
        let left = store.jobs().get(second.id).await.unwrap().unwrap();
        assert_eq!(left.finished_at, None, "{table}");

        let allowed = format!("DROP TRIGGER refuse ON {table}");
        sqlx::raw_sql(sqlx::AssertSqlSafe(allowed))
            .execute(&pool)
            .await
            .unwrap();
        let again = ok(kage(&env).args(["job", "end-flows"]));
        let named = format!("ended 1 open flow that can act\n{}", second.id);
        assert_eq!(again.trim(), named, "{table}");
        for flow in [&first, &second] {
            let job = store.jobs().get(flow.id).await.unwrap().unwrap();
            assert_eq!(job.state, JobState::Failed, "{table}");
            assert_eq!(job.error.as_deref(), Some("backup_restored"), "{table}");
            assert_eq!((job.items_failed, job.items_pending()), (2, 0), "{table}");
        }
        let audited: Vec<(String, Value)> = sqlx::query_as(
            "SELECT outcome, details FROM audit_events WHERE action = 'jobs.end_flows'
             ORDER BY at DESC, id DESC LIMIT 2",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let events = [("success", second.id), ("failure", first.id)]
            .map(|(outcome, flow)| (outcome.to_owned(), json!({ "jobs": [flow] })));
        assert_eq!(audited, events, "{table}");
    }
    pool.close().await;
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
    let start = kage_core::duration::whole_micros(Timestamp::now());
    let mut jobs = Vec::new();
    for owner in [&one, &two] {
        store.api_keys().insert(owner).await.unwrap();
    }
    for (owner, minute) in [(&one, 0), (&two, 1), (&one, 2)] {
        let mut job = job(owner, start + SignedDuration::from_mins(minute));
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
