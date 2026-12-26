// try: the longest and strangest values the code lets through, written through the repos and read back; a refused write leaves nothing
// crate: kage-store
// limit: 10m
//! The numbers in the output are these sentences:
//! 1 a text the API accepts (no NUL) is read back unchanged, any script and emoji (spec §16.1);
//! 2 text that looks like a JSON escape or an array literal is text like any other (§16.1);
//! 3 a URL of 8192 bytes and a host name of 253 characters are kept whole (§16.4);
//! 4 a key's name of 100 characters is kept, also as emoji (OpenAPI);
//! 5 an `Idempotency-Key` of 255 and a `session_id` of 64 characters name their job and session;
//! 6 the largest numbers and the longest asset fields are kept as given;
//! 7 a number a column has no room for is an error, never wrapped or cut, and writes nothing;
//! 8 a cookie's name in any script is kept (§6.4);
//! 9 a cookie the tables cannot hold is left out and the others of the write are kept (§6.4);
//! 10 an empty list is written and read back as one;
//! 11 a write the database refuses leaves nothing of itself, and what stood stands (§16.6, §18);
//! 12 control characters other than NUL in a site's words do not cost the record (§18);
//! 13 a browser's log keeps 1000 entries, each cut at 4096 bytes at a character's border (§16.5);
//! 14 a result that was written is read back, also with a JSON-LD block as deeply nested as the
//!    extraction parses one (§14: every block that parses), alone and in a job's page of items.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::too_many_lines,
    missing_docs
)]

mod common;

use std::collections::BTreeSet;
use std::error::Error;
use std::fmt::{Debug, Display};

use common::{TestDb, now};
use jiff::{SignedDuration, Timestamp};
use kage_core::alert::AlertSeverity;
use kage_core::domain::{
    ApiKey, Attempt, AuditActor, AuditEvent, AuditOutcome, BandwidthUsage, CaptureNote,
    ConsoleEntry, CookieChange, DeliveryState, Exit, FetchRecord, Header, HealthEvent, HeldCookie,
    HttpCookie, Job, JobItem, JobItemState, JobKind, JobOrigin, JobState, KeyLimits,
    OfferedCookie, Persona, Render, RequestRecord, Scope, SelftestRun, Session, SessionId,
    SubjectKind, Timing, Visit, WebhookDelivery, WebhookEvent, hour_of,
};
use kage_core::ids::{
    ApiKeyId, AttemptId, AuditEventId, HealthEventId, JobId, JobItemId, RequestId, ResultId,
    SelftestRunId, WebhookDeliveryId,
};
use kage_core::outcome::Outcome;
use kage_store::StoreError;
use kage_store::repo::{Created, HttpAsset, Inserted, ResponseCacheEntry};
use serde_json::{Value, json};

type Back = Result<(), Box<dyn Error>>;

const SEED: u64 = 0x0053_0053_0053_0053;

/// Scripts, emoji, and the control characters that are not NUL.
const WILD: &str = "Zoë Łódź Ωμέγα עברית العربية 中文 한글 🙂👩‍👩‍👧‍👦🏳️‍🌈 e\u{301} \
                    [\u{1}\u{8}\u{b}\u{1f}\u{7f}\t\r\n\u{85}\u{2028}\u{feff}\u{ffff}\u{10ffff}]";

/// Text a careless writer of JSON, SQL or an array literal would change.
const ODD: [&str; 16] = [
    r"\",
    r"\\",
    r"\u0000",
    r"a\u0000b",
    r"\ud800",
    r"\u00",
    r#"\""#,
    r#"{"a":"#,
    "'; --",
    "%00",
    "$1",
    "NULL",
    "",
    "a,b",
    "{x}",
    "  padded  ",
];

#[derive(Default)]
struct Report {
    failed: Vec<String>,
}

impl Report {
    fn check(&mut self, n: u32, what: &str, held: bool, seen: impl Display) {
        if held {
            println!("ok {n} {what}");
        } else {
            let line = format!("not ok {n} {what}: {seen}");
            println!("{line}");
            self.failed.push(line);
        }
    }

    /// What was written against what came back.
    fn back<T: PartialEq + Debug, E: Display>(
        &mut self,
        n: u32,
        place: &str,
        wrote: &T,
        read: Result<Option<T>, E>,
    ) {
        match read {
            Ok(Some(read)) if read == *wrote => self.check(n, place, true, ""),
            Ok(Some(read)) => {
                let seen = differ(&format!("{wrote:?}"), &format!("{read:?}"));
                self.check(n, place, false, seen);
            }
            Ok(None) => self.check(n, place, false, "nothing read back"),
            Err(error) => self.check(n, place, false, format!("expected it back, got: {error}")),
        }
    }
}

/// Where two long texts part, and a little of each there.
fn differ(wrote: &str, read: &str) -> String {
    let at = wrote
        .chars()
        .zip(read.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let cut = |text: &str| -> String { text.chars().skip(at.saturating_sub(20)).take(70).collect() };
    format!(
        "differs at character {at}: wrote {:?}, read {:?}",
        cut(wrote),
        cut(read)
    )
}

/// xorshift64, so that a run can be replayed from the printed seed.
struct Rng(u64);

impl Rng {
    fn pick(&mut self, among: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % among as u64).unwrap()
    }

    /// `bytes` letters and digits that an index cannot compress away.
    fn ascii(&mut self, bytes: usize) -> String {
        const FROM: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        (0..bytes)
            .map(|_| char::from(FROM[self.pick(FROM.len())]))
            .collect()
    }

    /// Exactly `bytes` bytes of characters of two to four bytes, filled up
    /// with `x`.
    fn wide(&mut self, bytes: usize) -> String {
        let mut text = String::new();
        loop {
            let base = [0x0391, 0x4E00, 0x1F300][self.pick(3)];
            let next = char::from_u32(base + u32::try_from(self.pick(200)).unwrap());
            let Some(next) = next else { continue };
            if text.len() + next.len_utf8() > bytes {
                break;
            }
            text.push(next);
        }
        while text.len() < bytes {
            text.push('x');
        }
        text
    }

    fn host(&mut self) -> String {
        let label = |rng: &mut Self, length| rng.ascii(length).to_ascii_lowercase();
        format!(
            "{}.{}.{}.{}",
            label(self, 63),
            label(self, 63),
            label(self, 63),
            label(self, 61)
        )
    }
}

async fn new_request(db: &TestDb) -> Result<RequestRecord, StoreError> {
    let request = common::request(None);
    db.store.requests().insert(&request).await?;
    Ok(request)
}

fn attempt(request: RequestId) -> Attempt {
    Attempt {
        id: AttemptId::new(),
        request_id: request,
        n: 1,
        persona_id: None,
        engine: None,
        exit: Some(Exit::Pool),
        render: Render::Http,
        started_at: now(),
        finished_at: now(),
        status: Some(200),
        final_url: Some("https://example.org/".to_owned()),
        redirects: Vec::new(),
        truncated: false,
        outcome: Outcome::Ok,
        block: None,
        timing: Timing::default(),
        seed: None,
        reason: None,
        patience_ms: None,
        is_final: true,
    }
}

fn result(request: RequestId) -> FetchRecord {
    FetchRecord {
        id: ResultId::new(),
        request_id: request,
        outcome: Outcome::Ok,
        status: Some(200),
        headers: Vec::new(),
        final_url: None,
        redirects: Vec::new(),
        truncated: false,
        extract: None,
        reading: None,
        xhr: None,
        artifacts: Vec::new(),
        persona: None,
        block: None,
        cached: false,
        cached_at: None,
        reason: None,
        visit: Visit::default(),
        created_at: now(),
    }
}

fn job(key: ApiKeyId) -> Job {
    Job {
        id: JobId::new(),
        api_key_id: key,
        kind: JobKind::Batch,
        state: JobState::Queued,
        spec: json!({ "type": "batch" }),
        idempotency_key: None,
        idempotency_hash: None,
        idempotency_until: None,
        origin: JobOrigin::Api,
        webhook_url: None,
        webhook_secret: None,
        items_total: 0,
        items_succeeded: 0,
        items_failed: 0,
        items_cancelled: 0,
        lost_leases: 0,
        cancel_requested: false,
        error: None,
        deadline: None,
        paused_until: None,
        paused_reason: None,
        created_at: now(),
        started_at: None,
        finished_at: None,
    }
}

fn item(job: JobId, seq: u64) -> JobItem {
    JobItem {
        id: JobItemId::new(),
        job_id: job,
        seq,
        state: JobItemState::Queued,
        input: json!({ "url": "https://example.org/" }),
        site: Some("example.org".to_owned()),
        request_id: None,
        outcome: None,
        output: None,
        error: None,
        not_before: None,
        claims: 0,
        created_at: now(),
        started_at: None,
        finished_at: None,
    }
}

fn cookie(name: &str, value: &str) -> HttpCookie {
    HttpCookie {
        domain: "example.org".to_owned(),
        host_only: true,
        path: "/".to_owned(),
        name: name.to_owned(),
        value: value.to_owned(),
        secure: true,
        http_only: false,
        same_site: None,
        expires_at: None,
        created_at: now(),
        last_used_at: now(),
    }
}

fn change(of: &HttpCookie) -> CookieChange {
    CookieChange {
        domain: of.domain.clone(),
        host_only: of.host_only,
        path: of.path.clone(),
        name: of.name.clone(),
        secure: of.secure,
        held: Some(HeldCookie::of(of)),
        offered: Some(OfferedCookie::Cookie {
            state: HeldCookie::of(of),
            secure: true,
        }),
        moved: false,
    }
}

fn asset(url: String, stored_at: Timestamp) -> HttpAsset {
    HttpAsset {
        url,
        host: "example.org".to_owned(),
        etag: Some("\"v1\"".to_owned()),
        last_modified: None,
        fresh_until: None,
        policy: String::new(),
        varied_by: None,
        stored_at,
    }
}

fn traffic(domain: &str, bytes_up: u64) -> BandwidthUsage {
    BandwidthUsage {
        hour: hour_of(now()),
        persona_id: None,
        egress: Exit::Pool,
        domain: domain.to_owned(),
        bytes_up,
        bytes_down: 1,
    }
}

async fn count(db: &TestDb, query: &'static str, of: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(query)
        .bind(of)
        .fetch_one(db.store.pool())
        .await
}

/// Sentences 1 and 2: the same texts in every text and jsonb column.
async fn everywhere(db: &TestDb, report: &mut Report, n: u32, words: &[String]) -> Back {
    let store = &db.store;
    let all = words.join(" | ");
    // Every word as a value and, but for the empty one, as an object's name.
    let by_name: serde_json::Map<String, Value> = words
        .iter()
        .map(|word| (format!("k{word}"), json!(word)))
        .collect();
    let document = json!({ "list": words, "by_name": by_name });

    let mut request = common::request(None);
    request.url = format!("https://example.org/?q={all}");
    request.spec = document.clone();
    let read = async {
        store.requests().insert(&request).await?;
        store.requests().get(request.id).await
    }
    .await;
    report.back(n, "requests: url, spec", &request, read);

    let mut tried = attempt(request.id);
    tried.final_url = Some(all.clone());
    tried.redirects = words.to_vec();
    tried.reason = Some(all.clone());
    let read = async {
        store.attempts().insert(&tried).await?;
        let list = store.attempts().list_for_request(request.id).await?;
        Ok::<_, StoreError>(list.into_iter().next())
    }
    .await;
    report.back(n, "attempts: final_url, redirects, reason", &tried, read);

    let mut record = result(request.id);
    record.headers = words
        .iter()
        .map(|word| Header {
            name: format!("x-{word}"),
            value: word.clone(),
        })
        .collect();
    record.final_url = Some(all.clone());
    record.redirects = words.to_vec();
    record.extract = Some(document.clone());
    record.reading = Some(document.clone());
    record.xhr = Some(document.clone());
    record.reason = Some(all.clone());
    record.visit.console = Some(vec![ConsoleEntry::bounded("log", &all, &all, Some(&all))]);
    record.visit.side_effects = words.to_vec();
    record.visit.capture_notes = vec![CaptureNote {
        capture: all.clone(),
        kind: all.clone(),
        message: all.clone(),
    }];
    let read = async {
        store.results().insert(&record).await?;
        store.results().get(record.id).await
    }
    .await;
    report.back(n, "results: every text and jsonb column", &record, read);

    let key = common::seed_key(store).await;
    let mut batch = job(key.id);
    batch.spec = document.clone();
    batch.webhook_url = Some(all.clone());
    batch.error = Some(all.clone());
    batch.paused_reason = Some(all.clone());
    let read = async {
        store.jobs().insert(&batch).await?;
        store.jobs().get(batch.id).await
    }
    .await;
    report.back(n, "jobs: spec, webhook_url, error, paused_reason", &batch, read);

    let mut one = item(batch.id, 0);
    one.input = document.clone();
    // An index holds this column, unlike the others here: one word of them.
    one.site = Some(words[0].clone());
    one.output = Some(document.clone());
    one.error = Some(all.clone());
    let read = async {
        store.job_items().insert(&one).await?;
        let list = store.job_items().list(batch.id, None, 10).await?;
        Ok::<_, StoreError>(list.into_iter().next())
    }
    .await;
    report.back(n, "job_items: input, site, output, error", &one, read);

    let event = AuditEvent {
        id: AuditEventId::new(),
        at: now(),
        actor: AuditActor::Cli,
        action: all.clone(),
        target: Some(all.clone()),
        outcome: AuditOutcome::Success,
        details: document.clone(),
    };
    let read = async {
        store.audit_events().insert(&event).await?;
        let list = store.audit_events().list(None, 100).await?;
        Ok::<_, StoreError>(list.into_iter().find(|e| e.id == event.id))
    }
    .await;
    report.back(n, "audit_events: action, target, details", &event, read);

    let health = HealthEvent {
        id: HealthEventId::new(),
        at: now(),
        subject_kind: SubjectKind::Sidecar,
        subject_id: None,
        kind: all.clone(),
        severity: AlertSeverity::Info,
        details: document.clone(),
    };
    let read = async {
        store.health_events().insert(&health).await?;
        let list = store.health_events().recent(None, 100).await?;
        Ok::<_, StoreError>(list.into_iter().find(|e| e.id == health.id))
    }
    .await;
    report.back(n, "health_events: kind, details", &health, read);

    let delivery = WebhookDelivery {
        id: WebhookDeliveryId::new(),
        job_id: batch.id,
        event: WebhookEvent::JobCompleted,
        origin: all.clone(),
        body: all.clone(),
        state: DeliveryState::Pending,
        attempts: 0,
        next_attempt_at: Some(now()),
        created_at: now(),
        finished_at: None,
    };
    let read = async {
        store.webhooks().enqueue(&delivery).await?;
        store.webhooks().get(delivery.id).await
    }
    .await;
    report.back(n, "webhook_deliveries: origin, body", &delivery, read);

    let persona = common::seed_persona(store).await;
    let run = SelftestRun {
        id: SelftestRunId::new(),
        persona_id: persona.id,
        engine: persona.engine,
        render: Render::Browser,
        started_at: now(),
        finished_at: now(),
        passed: true,
        score: Some(100.0),
        findings: document,
    };
    let read = async {
        store.selftest_runs().insert(&run).await?;
        store.selftest_runs().latest(persona.id, Render::Browser).await
    }
    .await;
    report.back(n, "selftest_runs: findings", &run, read);

    let jar: Vec<HttpCookie> = words
        .iter()
        .enumerate()
        .map(|(i, word)| cookie(&format!("c{i}"), word))
        .collect();
    let read = async {
        store
            .http_cookies()
            .replace(persona.proxy_id, Some(persona.id), &jar)
            .await?;
        let list = store
            .http_cookies()
            .list(persona.proxy_id, Some(persona.id))
            .await?;
        Ok::<_, StoreError>(Some(list))
    }
    .await;
    report.back(n, "http_cookies: values", &jar, read);
    Ok(())
}

/// Sentences 3 to 5.
async fn longest_texts(db: &TestDb, report: &mut Report, rng: &mut Rng) -> Back {
    let store = &db.store;
    let stem = "https://example.org/?q=";
    let url = format!("{stem}{}", rng.ascii(8192 - stem.len()));
    let host = rng.host();

    let mut request = common::request(None);
    request.url.clone_from(&url);
    request.domain.clone_from(&host);
    let read = async {
        store.requests().insert(&request).await?;
        store.requests().get(request.id).await
    }
    .await;
    report.back(3, "a request of 8192 bytes of URL at a 253 character host", &request, read);
    let mut tried = attempt(request.id);
    tried.final_url = Some(url.clone());
    tried.redirects = vec![url.clone(); 10];
    let read = async {
        store.attempts().insert(&tried).await?;
        let list = store.attempts().list_for_request(request.id).await?;
        Ok::<_, StoreError>(list.into_iter().next())
    }
    .await;
    report.back(3, "an attempt with ten such redirects", &tried, read);
    let mut record = result(request.id);
    record.final_url = Some(url.clone());
    record.redirects = vec![url.clone(); 10];
    let read = async {
        store.results().insert(&record).await?;
        store.results().get(record.id).await
    }
    .await;
    report.back(3, "a result with ten such redirects", &record, read);
    let entry = ResponseCacheEntry {
        cache_key: rng.ascii(64),
        url_key: url,
        result_id: record.id,
        api_key_id: None,
        cached_at: now(),
        expires_at: now() + SignedDuration::from_hours(1),
    };
    let read = async {
        store.response_cache().put(&entry).await?;
        store.response_cache().get(&entry.cache_key, now()).await
    }
    .await;
    report.back(3, "a cache entry of that URL", &entry, read);
    let added = store.bandwidth().add(&[traffic(&host, 7)]).await;
    let rows = count(db, "SELECT count(*) FROM bandwidth_usage WHERE domain = $1", &host).await?;
    report.check(
        3,
        "traffic of a 253 character host is counted",
        added.is_ok() && rows == 1,
        format!("add: {added:?}, rows: {rows}"),
    );

    for (what, name) in [
        ("100 emoji", "🙂".repeat(100)),
        ("100 wide characters", rng.wide(400).chars().take(100).collect()),
    ] {
        let key: ApiKey = common::api_key(&name, &[Scope::Fetch]);
        let read = async {
            store.api_keys().insert(&key).await?;
            store.api_keys().get(key.id).await
        }
        .await;
        report.back(4, &format!("a key named with {what}"), &key, read);
    }

    let key = common::seed_key(store).await;
    let mut visible: String = ('!'..='~').collect();
    visible.push_str(&rng.ascii(255 - visible.len()));
    let mut named = job(key.id);
    named.idempotency_key = Some(visible.clone());
    named.idempotency_hash = Some([3; 32]);
    named.idempotency_until = Some(now() + SignedDuration::from_hours(24));
    let read = async {
        store.jobs().insert(&named).await?;
        store.jobs().find_by_idempotency_key(key.id, &visible).await
    }
    .await;
    report.back(5, "a job found by an Idempotency-Key of 255 characters", &named, read);
    let mut again = job(key.id);
    again.idempotency_key = named.idempotency_key.clone();
    again.idempotency_hash = Some([3; 32]);
    let second = store.jobs().create(&again, &[], now()).await;
    report.check(
        5,
        "the same 255 characters again name the first job",
        matches!(&second, Ok(Created::Existing(first)) if first.id == named.id),
        format!("{:?}", second.map(|made| matches!(made, Created::New))),
    );

    let persona = common::seed_persona(store).await;
    let id = SessionId::new(format!("A_z.0-{}", rng.ascii(58)))?;
    let session = Session {
        id,
        api_key_id: key.id,
        persona_id: persona.id,
        created_at: now(),
        last_used_at: now(),
        expires_at: now() + SignedDuration::from_hours(1),
        domain: Some(host),
    };
    let made = store.sessions().insert(&session, 100).await;
    report.check(
        5,
        "a session id of 64 characters opens",
        matches!(made, Ok(Inserted::New)),
        format!("{made:?}"),
    );
    let read = store.sessions().get(key.id, &session.id).await;
    report.back(5, "the session with that id and a 253 character domain", &session, read);
    Ok(())
}

/// Sentences 6 and 7.
async fn numbers(db: &TestDb, report: &mut Report, rng: &mut Rng) -> Back {
    let store = &db.store;
    let int = u32::try_from(i32::MAX)?;
    let long = u64::try_from(i64::MAX)?;

    for (what, most) in [("the API's largest budgets", 100_000), ("i32::MAX", int)] {
        let mut key = common::api_key(what, &[Scope::Fetch]);
        key.limits = KeyLimits {
            requests_per_minute: most,
            max_concurrent: most,
            daily_page_budget: Some(most),
        };
        let read = async {
            store.api_keys().insert(&key).await?;
            store.api_keys().get(key.id).await
        }
        .await;
        report.back(6, &format!("a key with {what}"), &key, read);
    }
    let request = new_request(db).await?;
    let mut last = attempt(request.id);
    last.n = int;
    last.patience_ms = Some(long);
    last.timing.total_ms = u64::MAX;
    last.timing.dns_ms = Some(u64::MAX);
    let read = async {
        store.attempts().insert(&last).await?;
        let list = store.attempts().list_for_request(request.id).await?;
        Ok::<_, StoreError>(list.into_iter().next())
    }
    .await;
    report.back(6, "an attempt: n, patience_ms, timing at their ends", &last, read);
    let key = common::seed_key(store).await;
    let mut full = job(key.id);
    full.items_total = int;
    full.items_succeeded = int;
    full.items_failed = int;
    full.items_cancelled = int;
    let read = async {
        store.jobs().insert(&full).await?;
        store.jobs().get(full.id).await
    }
    .await;
    report.back(6, "a job's counters at i32::MAX", &full, read);
    let mut far = item(full.id, long);
    far.claims = int;
    let read = async {
        store.job_items().insert(&far).await?;
        let list = store.job_items().list(full.id, None, u32::MAX).await?;
        Ok::<_, StoreError>(list.into_iter().next())
    }
    .await;
    report.back(6, "an item at seq i64::MAX, listed with limit u32::MAX", &far, read);

    let persona = common::seed_persona(store).await;
    let stem = "https://example.org/";
    let mut longest = asset(format!("{stem}{}", rng.ascii(2048 - stem.len())), now());
    longest.etag = Some(rng.wide(1024));
    longest.last_modified = Some(rng.wide(1024));
    longest.policy = rng.wide(1024);
    longest.varied_by = Some(rng.wide(2048));
    let kept = vec![longest];
    let read = async {
        store
            .http_assets()
            .save(persona.id, persona.proxy_id, &kept, &[])
            .await?;
        let list = store.http_assets().list(persona.id, persona.proxy_id).await?;
        Ok::<_, StoreError>(Some(list))
    }
    .await;
    report.back(6, "an asset with every field at its longest, in bytes", &kept, read);

    // Sentence 7.
    let out = |error: &Result<(), StoreError>| matches!(error, Err(StoreError::OutOfRange { .. }));
    let mut key_over = common::api_key("over", &[Scope::Fetch]);
    key_over.limits.max_concurrent = u32::MAX;
    let refused = store.api_keys().insert(&key_over).await;
    let there = store.api_keys().get(key_over.id).await?.is_some();
    report.check(7, "a key with max_concurrent u32::MAX is refused", out(&refused) && !there, format!("{refused:?}, stored: {there}"));
    let mut job_over = job(key.id);
    job_over.items_total = u32::MAX;
    let refused = store.jobs().insert(&job_over).await;
    let there = store.jobs().get(job_over.id).await?.is_some();
    report.check(7, "a job with items_total u32::MAX is refused", out(&refused) && !there, format!("{refused:?}, stored: {there}"));
    let request = new_request(db).await?;
    let mut over = attempt(request.id);
    over.n = u32::MAX;
    let refused = store.attempts().insert(&over).await;
    report.check(7, "an attempt number u32::MAX is refused", out(&refused), format!("{refused:?}"));
    let mut over = attempt(request.id);
    over.patience_ms = Some(u64::MAX);
    let refused = store.attempts().insert(&over).await;
    report.check(7, "a patience of u64::MAX is refused", out(&refused), format!("{refused:?}"));
    let kept = store.attempts().list_for_request(request.id).await?.len();
    report.check(7, "neither attempt was written", kept == 0, format!("{kept} rows"));
    let refused = store.job_items().insert(&item(full.id, u64::MAX)).await;
    report.check(7, "an item at seq u64::MAX is refused", out(&refused), format!("{refused:?}"));
    let refused = store
        .bandwidth()
        .add(&[traffic("seven.example", 1), traffic("eight.example", u64::MAX)])
        .await;
    let rows = count(db, "SELECT count(*) FROM bandwidth_usage WHERE domain = $1", "seven.example").await?;
    report.check(
        7,
        "u64::MAX bytes are refused, and the good count before them in the same write is not half kept",
        out(&refused) && rows == 0,
        format!("{refused:?}, rows of the good one: {rows}"),
    );
    Ok(())
}

/// Sentences 8, 9 and 10.
async fn jars(db: &TestDb, report: &mut Report, rng: &mut Rng) -> Back {
    let store = &db.store;
    let persona: Persona = common::seed_persona(store).await;
    let (proxy, who) = (persona.proxy_id, Some(persona.id));
    let cookies = store.http_cookies();

    let jar: Vec<HttpCookie> = ["sess", "имя", "名前", "🍪", "e\u{301}", "é", "a b", "NAME", "name"]
        .iter()
        .map(|name| cookie(name, WILD))
        .collect();
    let read = async {
        cookies.replace(proxy, who, &jar).await?;
        Ok::<_, StoreError>(Some(cookies.list(proxy, who).await?))
    }
    .await;
    report.back(8, "a jar of names in several scripts, in its order", &jar, read);

    // domain + path + name, in bytes; 2600 are taken, 2601 are not.
    let path = format!("/{}", rng.ascii(1023));
    let room = 2600 - "example.org".len() - path.len();
    let big_value = "🙂".repeat(1024);
    let mut jar = Vec::new();
    let mut fit = Vec::new();
    for (name, fits) in [
        ("first".to_owned(), true),
        (rng.ascii(room), true),
        (rng.ascii(room + 1), false),
        (rng.wide(room), true),
        ("last".to_owned(), true),
    ] {
        let mut one = cookie(&name, &big_value);
        one.path.clone_from(&path);
        if name == "first" || name == "last" {
            one.path = "/".to_owned();
        }
        if fits {
            fit.push(one.clone());
        }
        jar.push(one);
    }
    let changes: Vec<CookieChange> = jar.iter().map(change).collect();
    let written = cookies.replace_with_changes(proxy, who, &jar, &changes).await;
    report.check(9, "a jar with a cookie of 2601 bytes of key is written", written.is_ok(), format!("{written:?}"));
    let read = cookies.list(proxy, who).await.map(Some);
    report.back(9, "all but that cookie are kept, those of 2600 bytes too", &fit, read);
    let mut wanted: Vec<String> = fit.iter().map(|c| c.name.clone()).collect();
    wanted.sort();
    let read = cookies.changes(proxy, who).await.map(|list| {
        let mut names: Vec<String> = list.into_iter().map(|c| c.name).collect();
        names.sort();
        Some(names)
    });
    report.back(9, "and so are their changes", &wanted, read);

    let written = cookies.replace_with_changes(proxy, who, &[], &[]).await;
    let left = (cookies.list(proxy, who).await?.len(), cookies.changes(proxy, who).await?.len());
    report.check(10, "an empty jar replaces a full one", written.is_ok() && left == (0, 0), format!("{written:?}, left {left:?}"));
    let added = store.bandwidth().add(&[]).await;
    report.check(10, "no counts are added without an error", added.is_ok(), format!("{added:?}"));
    let saved = store.http_assets().save(persona.id, proxy, &[], &[]).await;
    report.check(10, "nothing changed of a persona's assets is saved", matches!(saved, Ok(true)), format!("{saved:?}"));
    let request = new_request(db).await?;
    let tried = attempt(request.id);
    let read = async {
        store.attempts().insert(&tried).await?;
        let list = store.attempts().list_for_request(request.id).await?;
        Ok::<_, StoreError>(list.into_iter().next())
    }
    .await;
    report.back(10, "an attempt without redirects", &tried, read);
    let mut bare = result(request.id);
    bare.visit.console = Some(Vec::new());
    bare.extract = Some(json!({}));
    bare.xhr = Some(json!([]));
    let read = async {
        store.results().insert(&bare).await?;
        store.results().get(bare.id).await
    }
    .await;
    report.back(10, "a result of empty lists, its empty log still a log", &bare, read);
    let key = common::seed_key(store).await;
    let empty = job(key.id);
    store.jobs().insert(&empty).await?;
    let items = store.job_items().list(empty.id, None, 10).await?.len();
    let read = store.job_items().list_read(empty.id, None, 10).await?.len();
    report.check(10, "a job without items lists none", items == 0 && read == 0, format!("{items} and {read}"));
    Ok(())
}

/// Sentence 11.
async fn refused(db: &TestDb, report: &mut Report) -> Back {
    let store = &db.store;
    let key = common::seed_key(store).await;

    // 500 items go in one statement: the bad one is in the second.
    let mut batch = job(key.id);
    batch.idempotency_key = Some("eleven".to_owned());
    batch.items_total = 501;
    let mut items: Vec<JobItem> = (0..501).map(|seq| item(batch.id, seq)).collect();
    items[500].input = json!({ "url": "a\u{0}b" });
    let made = store.jobs().create(&batch, &items, now()).await;
    let jobs = store.jobs().get(batch.id).await?.is_some();
    let rows = store.job_items().list(batch.id, None, 1000).await?.len();
    report.check(
        11,
        "a job whose 501st item the database refuses leaves no job and no item",
        made.is_err() && !jobs && rows == 0,
        format!("refused: {}, job: {jobs}, items: {rows}", made.is_err()),
    );
    items[500].input = json!({ "url": "ab" });
    let made = store.jobs().create(&batch, &items, now()).await;
    report.check(11, "and does not take its Idempotency-Key", matches!(made, Ok(Created::New)), format!("{:?}", made.err()));

    let persona = common::seed_persona(store).await;
    let (proxy, who) = (persona.proxy_id, Some(persona.id));
    let cookies = store.http_cookies();
    let old = vec![cookie("old", "1")];
    cookies.replace_with_changes(proxy, who, &old, &[change(&old[0])]).await?;
    let new = [cookie("good", "2"), cookie("bad", "3\u{0}")];
    let made = cookies.replace_with_changes(proxy, who, &new, &[change(&new[0])]).await;
    let jar = cookies.list(proxy, who).await?;
    let changes = cookies.changes(proxy, who).await?;
    report.check(
        11,
        "a refused jar leaves the old jar and its changes",
        made.is_err() && jar == old && changes == [change(&old[0])],
        format!("refused: {}, {} cookies, {} changes", made.is_err(), jar.len(), changes.len()),
    );

    let first = vec![asset("https://example.org/old.css".to_owned(), now())];
    store.http_assets().save(persona.id, proxy, &first, &[]).await?;
    let mut over = asset("https://example.org/over.css".to_owned(), now());
    over.etag = Some("e".repeat(1025));
    let second = [asset("https://example.org/new.css".to_owned(), now()), over];
    let made = store
        .http_assets()
        .save(persona.id, proxy, &second, std::slice::from_ref(&first[0].url))
        .await;
    let kept = store.http_assets().list(persona.id, proxy).await?;
    report.check(
        11,
        "an asset with an etag of 1025 bytes is refused and the save changes nothing",
        made.is_err() && kept == first,
        format!("refused: {}, {} rows", made.is_err(), kept.len()),
    );

    let new_proxy = common::proxy("ref-eleven");
    let event = |kind: &str| HealthEvent {
        id: HealthEventId::new(),
        at: now(),
        subject_kind: SubjectKind::Proxy,
        subject_id: Some(new_proxy.id.as_uuid()),
        kind: kind.to_owned(),
        severity: AlertSeverity::Info,
        details: json!({}),
    };
    let made = store
        .proxies()
        .insert_noting(&new_proxy, &[event("arrived"), event("bad\u{0}")])
        .await;
    let there = store.proxies().get(new_proxy.id).await?.is_some();
    let noted = store.health_events().recent(Some(SubjectKind::Proxy), 100).await?.len();
    report.check(
        11,
        "a proxy with a refused event is not stored, nor its good event",
        made.is_err() && !there && noted == 0,
        format!("refused: {}, proxy: {there}, events: {noted}", made.is_err()),
    );

    let request = new_request(db).await?;
    let mut record = result(request.id);
    record.headers = vec![Header {
        name: "x-a".to_owned(),
        value: "a\u{0}".to_owned(),
    }];
    let made = store.results().insert(&record).await;
    let result_there = store.results().get_by_request(request.id).await?.is_some();
    let after = store.requests().get(request.id).await?;
    report.check(
        11,
        "a refused result leaves no result and the request open",
        made.is_err() && !result_there && after.as_ref() == Some(&request),
        format!("refused: {}, result: {result_there}", made.is_err()),
    );
    Ok(())
}

/// Sentences 12 and 13.
async fn sites_words(db: &TestDb, report: &mut Report) -> Back {
    let store = &db.store;
    let control: String = ('\u{1}'..'\u{a0}')
        .filter(|c| c.is_control())
        .chain(['\u{2028}', '\u{feff}', '\u{fffd}', '\u{ffff}', '\u{10ffff}'])
        .collect();
    let request = new_request(db).await?;
    let mut tried = attempt(request.id);
    tried.final_url = Some(control.clone());
    tried.reason = Some(control.clone());
    let read = async {
        store.attempts().insert(&tried).await?;
        let list = store.attempts().list_for_request(request.id).await?;
        Ok::<_, StoreError>(list.into_iter().next())
    }
    .await;
    report.back(12, "an attempt with every control character but NUL", &tried, read);
    let mut record = result(request.id);
    record.headers = vec![Header {
        name: "x-control".to_owned(),
        value: control.clone(),
    }];
    record.extract = Some(json!({ "title": control }));
    record.visit.console = Some(vec![ConsoleEntry::bounded("log", "console-api", &control, None)]);
    let read = async {
        store.results().insert(&record).await?;
        store.results().get(record.id).await
    }
    .await;
    report.back(12, "a result with them in a header, the title and the log", &record, read);

    // Sentence 13: 1 + 1023 * 4 bytes fit, one emoji more does not.
    let text = format!("a{}", "🙂".repeat(2000));
    let entries = Visit::console_of(
        (0..1005).map(|_| ConsoleEntry::bounded("log", "console-api", &text, None)),
    );
    let longest = entries.iter().map(|e| e.text.len()).max();
    report.check(
        13,
        "1005 entries become 1000, each at most 4096 bytes",
        entries.len() == 1000 && longest == Some(4093),
        format!("{} entries, longest {longest:?}", entries.len()),
    );
    let request = new_request(db).await?;
    let mut record = result(request.id);
    record.visit.console = Some(entries);
    let read = async {
        store.results().insert(&record).await?;
        store.results().get(record.id).await
    }
    .await;
    report.back(13, "such a log is read back", &record, read);
    Ok(())
}

/// Sentence 14: the extraction parses a JSON-LD block with `serde_json` and
/// stores it as `extract.jsonld[..]`, two levels further down.
async fn nesting(db: &TestDb, report: &mut Report) -> Back {
    let store = &db.store;
    let block = |depth: usize| format!("{}1{}", r#"{"a":"#.repeat(depth), "}".repeat(depth));
    let deepest = (1..=1000)
        .take_while(|depth| serde_json::from_str::<Value>(&block(*depth)).is_ok())
        .last()
        .ok_or("no depth parses")?;
    println!("the deepest JSON-LD block that parses: {deepest} objects in one another");

    let key = common::seed_key(store).await;
    for depth in [64, deepest - 3, deepest - 2, deepest - 1, deepest] {
        let parsed: Value = serde_json::from_str(&block(depth))?;
        let extract = json!({ "title": "t", "jsonld": [parsed] });
        let request = new_request(db).await?;
        let mut record = result(request.id);
        record.extract = Some(extract.clone());
        store.results().insert(&record).await?;
        match store.results().get(record.id).await {
            Ok(read) => report.check(
                14,
                &format!("a result with a block of depth {depth} is read back"),
                read.and_then(|r| r.extract) == Some(extract.clone()),
                "it came back changed",
            ),
            Err(error) => report.check(
                14,
                &format!("a result with a block of depth {depth} is read back"),
                false,
                format!("written without an error, then: {error}"),
            ),
        }

        // A job of two items: the one with this result, and a plain one.
        let mut batch = job(key.id);
        batch.items_total = 2;
        let mut with = item(batch.id, 0);
        with.request_id = Some(request.id);
        let items = [with, item(batch.id, 1)];
        store.jobs().create(&batch, &items, now()).await?;
        let page = store.job_items().list_read(batch.id, None, 10).await;
        let what = format!("the page of a job's items with that result, depth {depth}, lists both");
        match page {
            Ok(page) => {
                let seen: BTreeSet<u64> = page.iter().map(|read| read.item.seq).collect();
                let kept = page.first().and_then(|read| read.result.as_ref()?.extract.clone());
                report.check(
                    14,
                    &what,
                    seen.len() == 2 && kept == Some(extract),
                    format!("{} items", seen.len()),
                );
            }
            Err(error) => report.check(14, &what, false, format!("no item of the page: {error}")),
        }
    }
    Ok(())
}

#[tokio::test]
async fn values_at_their_ends_come_back_and_a_refused_write_leaves_nothing() {
    let db = TestDb::migrated().await;
    let mut report = Report::default();
    let mut rng = Rng(SEED);
    println!("seed {SEED:#x}");

    let natural: Vec<String> = vec![WILD.to_owned(), "🙂".repeat(20_000)];
    let odd: Vec<String> = ODD.iter().map(|word| (*word).to_owned()).collect();

    macro_rules! part {
        ($n:expr, $run:expr) => {
            if let Err(error) = $run.await {
                report.check($n, "the part ran to its end", false, error);
            }
        };
    }
    part!(1, everywhere(&db, &mut report, 1, &natural));
    part!(2, everywhere(&db, &mut report, 2, &odd));
    part!(3, longest_texts(&db, &mut report, &mut rng));
    part!(6, numbers(&db, &mut report, &mut rng));
    part!(8, jars(&db, &mut report, &mut rng));
    part!(11, refused(&db, &mut report));
    part!(12, sites_words(&db, &mut report));
    part!(14, nesting(&db, &mut report));

    assert!(
        report.failed.is_empty(),
        "{} checks did not hold:\n{}",
        report.failed.len(),
        report.failed.join("\n")
    );
}
