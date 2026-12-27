//! A key's jobs as a list (F40), the queries a page of jobs or of items
//! takes, and the acceptance of a job by a key that is at its limits or
//! asks for many at once (F230). No worker runs here: what is accepted
//! stays queued.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::sync::Once;
use std::time::Duration;

use axum::http::{Method, StatusCode};
use common::sched::lab::FAST;
use common::{Api, Reply, ask, request};
use jiff::Timestamp;
use kage_core::config::Config;
use kage_core::domain::{
    Attempt, Engine, FetchRecord, JobItemState, Level, Render, RequestRecord, Scope, SessionId,
    Timing, Visit,
};
use kage_core::ids::{ApiKeyId, AttemptId, JobId, RequestId, ResultId};
use kage_core::outcome::Outcome;
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tracing::field::{Field, Visit as Fields};
use tracing::span;

thread_local! {
    /// The statements sqlx said it ran on this thread: a test and all it
    /// spawns run on one.
    static RAN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Notes the statements sqlx says it ran.
struct Statements;

struct Text(String);

impl Fields for Text {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let _ = write!(self.0, "{}={value:?} ", field.name());
    }
}

impl tracing::Subscriber for Statements {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        metadata.target() == "sqlx::query"
    }

    fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
        span::Id::from_u64(1)
    }

    fn record(&self, _: &span::Id, _: &span::Record<'_>) {}

    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut text = Text(String::new());
        event.record(&mut text);
        RAN.with_borrow_mut(|ran| ran.push(text.0));
    }

    fn enter(&self, _: &span::Id) {}

    fn exit(&self, _: &span::Id) {}
}

/// An API whose statements are noted. The one subscriber of the process is
/// there before the first statement: whether anybody listens is remembered
/// for the whole process, and one of a single test would be missed while
/// others run.
async fn lab(adjust: impl FnOnce(&mut Config)) -> Api {
    static LISTENING: Once = Once::new();
    LISTENING.call_once(|| tracing::subscriber::set_global_default(Statements).unwrap());
    Api::start_with(1, 149, FAST, adjust).await
}

/// How many statements that say `word` ran since the last were forgotten.
fn ran(word: &str) -> usize {
    RAN.with_borrow(|ran| {
        ran.iter()
            .filter(|statement| statement.contains(word))
            .count()
    })
}

/// How many statements one request ran on jobs and what belongs to them;
/// the key that asked is looked up beside.
async fn during(asked: impl Future<Output = Reply>) -> (usize, Value) {
    const TABLES: [&str; 6] = [
        "jobs",
        "job_items",
        "requests",
        "results",
        "attempts",
        "webhook",
    ];
    RAN.take();
    let reply = asked.await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
    let count = RAN.with_borrow(|ran| {
        ran.iter()
            .filter(|statement| !statement.contains("FROM api_keys"))
            .filter(|statement| TABLES.iter().any(|table| statement.contains(table)))
            .count()
    });
    (count, reply.json())
}

fn batch(count: usize) -> Value {
    let urls: Vec<String> = (1..=count)
        .map(|number| Api::url(&format!("/listed/{number}")))
        .collect();
    json!({ "type": "batch", "urls": urls, "defaults": { "level": 3 } })
}

fn crawl(max_pages: u32) -> Value {
    json!({
        "type": "crawl", "seeds": [Api::url("/listed")], "max_pages": max_pages,
        "defaults": { "level": 3 },
    })
}

/// Posts a job that is accepted; returns its id.
async fn accepted(api: &Api, token: &str, body: &Value) -> String {
    let reply = api.post(token, "/v1/jobs", body).await;
    assert_eq!(reply.status, StatusCode::CREATED, "{:?}", reply.json());
    reply.json()["id"].as_str().unwrap().to_owned()
}

/// A page of a key's jobs: their ids, and the cursor of the next.
async fn page(api: &Api, token: &str, query: &str) -> (Vec<String>, Option<String>) {
    let reply = api.get(token, &format!("/v1/jobs?{query}")).await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.json());
    let page = reply.json();
    let ids = page["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|job| job["id"].as_str().unwrap().to_owned())
        .collect();
    (ids, page["next_cursor"].as_str().map(str::to_owned))
}

/// Posts a job from a task of its own.
fn posted(api: &Api, token: &str, body: &Value, idempotency: Option<&str>) -> JoinHandle<Reply> {
    let mut request = request(Method::POST, "/v1/jobs", Some(token), Some(body));
    if let Some(key) = idempotency {
        request
            .headers_mut()
            .insert("idempotency-key", key.parse().unwrap());
    }
    let router = api.router.clone();
    tokio::spawn(async move { ask(&router, request).await })
}

/// Waits until a statement of the API that says `word` waits for a lock a
/// test holds.
async fn until_one_waits(api: &Api, word: &str) {
    for _ in 0..1200 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE wait_event_type = 'Lock' AND query LIKE '%' || $1 || '%'",
        )
        .bind(word)
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap();
        if waiting > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("no statement waited for the lock within 30 s");
}

async fn stored_jobs(api: &Api, key: ApiKeyId) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM jobs WHERE api_key_id = $1")
        .bind(key.as_uuid())
        .fetch_one(api.lab.store().pool())
        .await
        .unwrap()
}

/// F40: a key lists its own jobs and nobody else's, not even an operator's
/// key, and not by another key's cursor. Each is what its own endpoint says.
#[tokio::test]
async fn a_key_lists_its_own_jobs_and_no_other_keys() {
    let mut api = lab(|_| {}).await;
    let mine = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let theirs = api.key(&[Scope::Jobs]).await;
    let operator = api.key(&[Scope::Jobs, Scope::Admin]).await;
    let nothing = api.key(&[Scope::Fetch]).await;
    assert_eq!(page(&api, &mine, "").await, (Vec::new(), None));

    let first = accepted(&api, &mine, &batch(2)).await;
    let foreign = accepted(&api, &theirs, &batch(1)).await;
    let second = accepted(&api, &mine, &crawl(7)).await;
    let foreign_too = accepted(&api, &theirs, &batch(1)).await;

    let (listed, next) = page(&api, &mine, "").await;
    assert_eq!(listed, [second.clone(), first.clone()], "newest first");
    assert_eq!(next, None);
    let (listed, _) = page(&api, &theirs, "").await;
    assert_eq!(listed, [foreign_too, foreign]);
    // An operator's key reads any job by its id; its list is its own.
    assert_eq!(
        api.get(&operator, &format!("/v1/jobs/{first}"))
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(page(&api, &operator, "").await, (Vec::new(), None));
    // The place in another key's list shows nothing of that list.
    let (_, cursor) = page(&api, &theirs, "limit=1").await;
    let (listed, _) = page(&api, &mine, &format!("cursor={}", cursor.unwrap())).await;
    assert!(
        listed.iter().all(|id| [&first, &second].contains(&id)),
        "{listed:?}"
    );

    let whole = api.get(&mine, "/v1/jobs").await.json();
    for job in whole["jobs"].as_array().unwrap() {
        let id = job["id"].as_str().unwrap();
        let alone = api.get(&mine, &format!("/v1/jobs/{id}")).await.json();
        assert_eq!(job, &alone);
    }
    assert_eq!(whole["jobs"][0]["crawl"]["max_pages"], 7);
    assert!(whole["jobs"][1]["crawl"].is_null());

    // What a page cannot be asked by, and who may not ask.
    for (query, field) in [
        ("limit=0", "limit"),
        ("limit=201", "limit"),
        ("cursor=1", "cursor"),
        ("cursor=-1_0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e", "cursor"),
        (
            "cursor=99999999999999999999_0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e",
            "cursor",
        ),
        ("cursor=1766400000000000_job", "cursor"),
    ] {
        let refused = api
            .get(&mine, &format!("/v1/jobs?{query}"))
            .await
            .problem(StatusCode::UNPROCESSABLE_ENTITY, "validation_failed");
        assert_eq!(refused["field"], field, "{query}");
    }
    api.get(&nothing, "/v1/jobs")
        .await
        .problem(StatusCode::FORBIDDEN, "scope_missing");
    api.shut_down().await;
}

/// F40: the pages hold every job there was when the first was read, each
/// once and newest first, while jobs are added between them, while the job
/// a cursor names is deleted, and when jobs share their moment.
#[tokio::test]
async fn paging_is_stable_while_jobs_are_added() {
    let mut api = lab(|_| {}).await;
    let (key, token) = api.key_with(&[Scope::Jobs], common::ROOMY).await;
    let mut there = Vec::new();
    for _ in 0..7 {
        there.push(accepted(&api, &token, &batch(1)).await);
    }
    // The middle five were accepted at the same moment.
    let ids: Vec<uuid::Uuid> = there[1..6].iter().map(|id| id.parse().unwrap()).collect();
    sqlx::query(
        "UPDATE jobs SET created_at = (SELECT max(created_at) FROM jobs WHERE id = ANY($1))
         WHERE id = ANY($1)",
    )
    .bind(&ids)
    .execute(api.lab.store().pool())
    .await
    .unwrap();
    let mut expected = there.clone();
    expected[1..6].sort();
    expected.reverse();

    let (mut read, mut cursor) = page(&api, &token, "limit=2").await;
    while let Some(next) = cursor {
        accepted(&api, &token, &batch(1)).await;
        let last: uuid::Uuid = read.last().unwrap().parse().unwrap();
        sqlx::query("DELETE FROM jobs WHERE id = $1")
            .bind(last)
            .execute(api.lab.store().pool())
            .await
            .unwrap();
        let (more, after) = page(&api, &token, &format!("limit=2&cursor={next}")).await;
        read.extend(more);
        cursor = after;
    }
    assert_eq!(read, expected);
    // Seven jobs at two a page: three were added and three deleted.
    assert_eq!(stored_jobs(&api, key).await, 7);
    api.shut_down().await;
}

/// Gives an item of a job a request with a result after two attempts.
async fn read_item(api: &Api, item: &kage_core::domain::JobItem, key: ApiKeyId) -> RequestId {
    let store = api.lab.store();
    let now = Timestamp::now();
    let id = RequestId::new();
    store
        .requests()
        .insert(&RequestRecord {
            id,
            api_key_id: Some(key),
            job_id: Some(item.job_id),
            session_id: Some(SessionId::new("listed-1").unwrap()),
            url: "https://example.org/".to_owned(),
            method: "GET".to_owned(),
            domain: "example.org".to_owned(),
            level: Level::Human,
            spec: item.input.clone(),
            created_at: now,
            finished_at: Some(now),
            outcome: Some(Outcome::Ok),
        })
        .await
        .unwrap();
    for (n, outcome) in [(1, Outcome::Timeout), (2, Outcome::Ok)] {
        store
            .attempts()
            .insert(&Attempt {
                id: AttemptId::new(),
                request_id: id,
                n,
                persona_id: Some(api.lab.personas[0].id),
                engine: Some(Engine::Chromium),
                exit: None,
                render: Render::Browser,
                started_at: now,
                finished_at: now,
                status: Some(200),
                final_url: None,
                redirects: Vec::new(),
                truncated: false,
                outcome,
                block: None,
                timing: Timing::default(),
                seed: None,
                reason: None,
                patience_ms: Some(1200),
                is_final: false,
            })
            .await
            .unwrap();
    }
    store
        .results()
        .insert(&FetchRecord {
            id: ResultId::new(),
            request_id: id,
            outcome: Outcome::Ok,
            status: Some(200),
            headers: Vec::new(),
            final_url: Some(format!("https://example.org/{}", item.seq)),
            redirects: Vec::new(),
            truncated: false,
            extract: None,
            xhr: None,
            artifacts: Vec::new(),
            persona: None,
            block: None,
            cached: false,
            cached_at: None,
            reason: None,
            visit: Visit::default(),
            reading: Some(json!({ "links": [1, 2, 3] })),
            created_at: now,
        })
        .await
        .unwrap();
    let mut ended = item.clone();
    ended.state = JobItemState::Succeeded;
    ended.request_id = Some(id);
    ended.outcome = Some(Outcome::Ok);
    ended.finished_at = Some(now);
    assert!(store.job_items().update(&ended).await.unwrap());
    id
}

/// F40: a page of items with their results is read with as many queries as
/// one item is (each item took three of its own before), and so is a page
/// of jobs. What it says of each is what the result's own endpoint says.
#[tokio::test]
async fn a_page_takes_as_many_queries_however_long_it_is() {
    let mut api = lab(|_| {}).await;
    let (key, token) = api
        .key_with(&[Scope::Jobs, Scope::Crawl, Scope::Fetch], common::ROOMY)
        .await;
    let job = accepted(&api, &token, &batch(8)).await;
    let items = api
        .lab
        .store()
        .job_items()
        .list(job.parse::<JobId>().unwrap(), None, 10)
        .await
        .unwrap();
    let mut requests = Vec::new();
    for item in &items[..6] {
        requests.push(read_item(&api, item, key).await);
    }
    // One ended without its page, and the last still waits.
    let mut failed = items[6].clone();
    failed.state = JobItemState::Failed;
    failed.request_id = Some(RequestId::new());
    failed.error = Some("interrupted".to_owned());
    failed.finished_at = Some(Timestamp::now());
    assert!(api.lab.store().job_items().update(&failed).await.unwrap());

    let at = format!("/v1/jobs/{job}/items");
    let (one, _) = during(api.get(&token, &format!("{at}?limit=1"))).await;
    let (all, whole) = during(api.get(&token, &at)).await;
    // The job itself, and the page.
    assert_eq!((one, all), (2, 2), "{:?}", RAN.take());

    // The same for a page of jobs, crawls among them: the jobs, and what
    // the crawls keep.
    for _ in 0..3 {
        accepted(&api, &token, &crawl(3)).await;
    }
    let (few, _) = during(api.get(&token, "/v1/jobs?limit=1")).await;
    let (many, listed) = during(api.get(&token, "/v1/jobs")).await;
    assert_eq!(listed["jobs"].as_array().unwrap().len(), 4);
    assert_eq!((few, many), (2, 2), "{:?}", RAN.take());

    let listed = whole["items"].as_array().unwrap();
    assert_eq!(listed.len(), 8);
    for (item, request) in listed.iter().zip(&requests) {
        let alone = api.get(&token, &format!("/v1/results/{request}")).await;
        assert_eq!(alone.status, StatusCode::OK);
        assert_eq!(item["result"], alone.json());
        assert_eq!(
            item["result"]["final_url"],
            format!("https://example.org/{}", item["seq"])
        );
        assert_eq!(item["result"]["session_id"], "listed-1");
    }
    assert_eq!(listed[6]["result"]["outcome"], "provider_error");
    assert!(listed[7]["result"].is_null());
    // Without results, the items alone.
    let bare = api.get(&token, &format!("{at}?results=false")).await.json();
    assert_eq!(bare["items"].as_array().unwrap().len(), 8);
    assert!(
        bare["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["result"].is_null())
    );
    api.shut_down().await;
}

/// F230: a key at its limit is refused before the job is planned and its
/// names are looked up. The job here is one the checks refuse, so that what
/// it is answered says which came first.
#[tokio::test]
async fn a_key_at_its_limit_is_refused_before_its_job_is_planned() {
    let mut api = lab(|config| {
        config.jobs.max_items = 4;
        config.jobs.max_open_per_key = 2;
        config.jobs.max_queued_items_per_key = Some(4);
    })
    .await;
    let token = api.key(&[Scope::Jobs, Scope::Crawl]).await;
    let bad = |count: usize| {
        json!({
            "type": "batch", "defaults": { "level": 3 },
            "urls": vec!["http://127.0.0.1/admin"; count],
        })
    };
    let bad_crawl = json!({
        "type": "crawl", "seeds": ["http://127.0.0.1/admin"], "defaults": { "level": 3 },
        "max_pages": 2,
    });
    // Within its limits the key is told what is wrong with the job.
    for body in [&bad(1), &bad_crawl] {
        let reply = api.post(&token, "/v1/jobs", body).await;
        assert_eq!(
            reply.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{:?}",
            reply.json()
        );
    }

    // Three items wait: one more fits, two do not.
    accepted(&api, &token, &batch(3)).await;
    let reply = api.post(&token, "/v1/jobs", &bad(1)).await;
    assert_eq!(reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    for body in [&bad(2), &bad_crawl] {
        let refused = api
            .post(&token, "/v1/jobs", body)
            .await
            .problem(StatusCode::TOO_MANY_REQUESTS, "jobs_limited");
        assert_eq!(refused["queued_items"], 3);
    }
    // Two jobs are open: no other is looked at.
    accepted(&api, &token, &batch(1)).await;
    let refused = api
        .post(&token, "/v1/jobs", &bad(1))
        .await
        .problem(StatusCode::TOO_MANY_REQUESTS, "jobs_limited");
    assert_eq!(refused["open_jobs"], 2);
    api.shut_down().await;
}

/// F230: a job that is slow to be stored holds up its own key's next job,
/// never another key's. The slow one waits in Postgres for an insert of the
/// same idempotency key that a transaction of the test has not ended.
#[tokio::test]
async fn a_job_being_stored_holds_up_no_other_key() {
    let mut api = lab(|_| {}).await;
    let (slow_key, slow) = api.key_with(&[Scope::Jobs], common::ROOMY).await;
    let other = api.key(&[Scope::Jobs]).await;
    let mut held = api.lab.store().pool().begin().await.unwrap();
    sqlx::query(
        "INSERT INTO jobs (id, api_key_id, kind, spec, idempotency_key, created_at)
         VALUES ($1, $2, 'batch', '{}', 'slow', now())",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(slow_key.as_uuid())
    .execute(&mut *held)
    .await
    .unwrap();
    let waiting = posted(&api, &slow, &batch(1), Some("slow"));
    until_one_waits(&api, "INSERT INTO jobs").await;

    let reply = tokio::time::timeout(
        Duration::from_secs(20),
        api.post(&other, "/v1/jobs", &batch(1)),
    )
    .await
    .expect("another key's job waits for this key's");
    assert_eq!(reply.status, StatusCode::CREATED);
    assert!(!waiting.is_finished());

    held.rollback().await.unwrap();
    assert_eq!(waiting.await.unwrap().status, StatusCode::CREATED);
    assert_eq!(stored_jobs(&api, slow_key).await, 1);
    api.shut_down().await;
}

/// F230: the limits hold when many jobs of one key arrive at once and every
/// one of them passed the first look at the limits: nothing can be stored
/// until all have looked.
#[tokio::test]
async fn a_keys_limits_hold_when_its_jobs_arrive_at_once() {
    const AT_ONCE: usize = 10;
    let mut api = lab(|config| {
        config.jobs.max_open_per_key = 3;
    })
    .await;
    let (key, token) = api.key_with(&[Scope::Jobs], common::ROOMY).await;
    RAN.take();
    // Readers pass this lock, writers wait for it.
    let mut held = api.lab.store().pool().begin().await.unwrap();
    sqlx::query("LOCK TABLE jobs IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *held)
        .await
        .unwrap();
    let asked: Vec<JoinHandle<Reply>> = (0..AT_ONCE)
        .map(|_| posted(&api, &token, &batch(1), None))
        .collect();
    // Each looked once on its way in, and the first again under the lock.
    for _ in 0..1200 {
        if ran("LATERAL") > AT_ONCE {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(ran("LATERAL") > AT_ONCE);
    held.rollback().await.unwrap();

    let mut made = BTreeSet::new();
    for one in asked {
        let reply = one.await.unwrap();
        if reply.status == StatusCode::CREATED {
            made.insert(reply.json()["id"].as_str().unwrap().to_owned());
        } else {
            let refused = reply.problem(StatusCode::TOO_MANY_REQUESTS, "jobs_limited");
            assert_eq!(refused["open_jobs"], 3);
        }
    }
    assert_eq!(made.len(), 3);
    assert_eq!(stored_jobs(&api, key).await, 3);
    api.shut_down().await;
}

/// F230: a crawl is stored with its `max_pages` or not at all, so that no job
/// of its key is weighed against pages the crawl does not have, and none is
/// left without where its caller goes away. A trigger of the test holds the
/// crawl as that is written; a job that looks at the limits meanwhile is not
/// refused.
#[tokio::test]
async fn a_crawl_that_is_half_stored_refuses_no_other_job() {
    const HELD: i64 = 230;
    let mut api = lab(|config| {
        config.jobs.max_items = 100;
        config.jobs.max_queued_items_per_key = Some(100);
    })
    .await;
    let (key, token) = api
        .key_with(&[Scope::Jobs, Scope::Crawl], common::ROOMY)
        .await;
    let pool = api.lab.store().pool().clone();
    for statement in [
        "CREATE FUNCTION held() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN PERFORM pg_advisory_xact_lock(230); RETURN NEW; END $$",
        "CREATE TRIGGER held BEFORE UPDATE OF crawl ON jobs
         FOR EACH ROW EXECUTE FUNCTION held()",
    ] {
        sqlx::query(statement).execute(&pool).await.unwrap();
    }
    let mut held = pool.begin().await.unwrap();
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(HELD)
        .execute(&mut *held)
        .await
        .unwrap();
    RAN.take();
    let slow = posted(&api, &token, &crawl(10), None);
    until_one_waits(&api, "UPDATE jobs").await;
    assert_eq!(stored_jobs(&api, key).await, 0);
    // The crawl looked at the limits twice, the batch once so far.
    let looked = ran("LATERAL");
    let other = posted(&api, &token, &batch(1), None);
    for _ in 0..1200 {
        if ran("LATERAL") > looked {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(ran("LATERAL") > looked);
    held.rollback().await.unwrap();

    let slow = slow.await.unwrap();
    assert_eq!(slow.status, StatusCode::CREATED, "{:?}", slow.json());
    assert_eq!(slow.json()["crawl"]["max_pages"], 10, "{:?}", slow.json());
    let other = other.await.unwrap();
    assert_eq!(other.status, StatusCode::CREATED, "{:?}", other.json());
    api.shut_down().await;
}

/// F230: the same request sent twice at once by a key with room for one
/// more job. The second looked its `Idempotency-Key` up before the first's
/// job was there and counts that job now: it is a replay, not a job too
/// many. The test stops it between the two, at the items it counts.
#[tokio::test]
async fn a_replay_that_meets_the_limit_is_still_a_replay() {
    let mut api = lab(|config| {
        config.jobs.max_open_per_key = 1;
    })
    .await;
    let token = api.key(&[Scope::Jobs]).await;
    let first = posted(&api, &token, &batch(1), Some("once")).await.unwrap();
    assert_eq!(first.status, StatusCode::CREATED);
    let key_of_it = "UPDATE jobs SET idempotency_key = $1";
    sqlx::query(key_of_it)
        .bind(None::<String>)
        .execute(api.lab.store().pool())
        .await
        .unwrap();

    let mut held = api.lab.store().pool().begin().await.unwrap();
    sqlx::query("LOCK TABLE job_items IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *held)
        .await
        .unwrap();
    let second = posted(&api, &token, &batch(1), Some("once"));
    until_one_waits(&api, "LATERAL").await;
    sqlx::query(key_of_it)
        .bind("once")
        .execute(&mut *held)
        .await
        .unwrap();
    held.commit().await.unwrap();

    let second = second.await.unwrap();
    assert_eq!(second.status, StatusCode::OK, "{:?}", second.json());
    assert_eq!(second.header("idempotency-replayed"), Some("true"));
    assert_eq!(second.json()["id"], first.json()["id"]);
    api.shut_down().await;
}
