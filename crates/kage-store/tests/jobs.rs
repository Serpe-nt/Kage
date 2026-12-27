//! The store as the job worker and the webhook sender use it (spec §16.6):
//! a job stored with its items in one go, idempotency keys and their time,
//! claims under a lease that skip what another worker holds, counters that
//! move with the items, deliveries that wait their turn, and what the
//! retention job and the purge delete.

// Each test follows one job, or one delivery, through its whole life.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

mod common;

use std::collections::HashMap;

use common::{Log, TestDb, now};
use jiff::{SignedDuration, Timestamp};
use jiff_sqlx::ToSqlx as _;
use kage_core::config::{ArtifactsConfig, DatabaseConfig};
use kage_core::domain::{
    ArtifactKind, ArtifactRef, Attempt, DeliveryState, Engine, Exit, FetchRecord, FrontierEntry,
    FrontierSource, FrontierState, Job, JobItem, JobItemState, JobKind, JobOrigin, JobState,
    PersonaSummary, Render, Scope, SessionId, Timing, Visit, WebhookAttempt, WebhookDelivery,
    WebhookEvent,
};
use kage_core::duration::HumanDuration;
use kage_core::ids::{
    ApiKeyId, ArtifactId, AttemptId, FrontierId, JobId, JobItemId, ResultId, WebhookDeliveryId,
};
use kage_core::outcome::{Block, Outcome};
use kage_core::secret::Secret;
use kage_store::repo::{AttemptEnd, Created, Deleted, JobCursor, Lease, ReadItem, Tally};
use kage_store::{ArtifactStore, NewArtifact, Store, StoreError};
use sqlx::Connection;
use uuid::Uuid;

/// How long a renewal waits for a lock.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(1);

fn job(api_key_id: ApiKeyId, created_at: Timestamp, items: u32) -> Job {
    Job {
        id: JobId::new(),
        api_key_id,
        kind: JobKind::Batch,
        state: JobState::Queued,
        spec: serde_json::json!({ "type": "batch" }),
        idempotency_key: None,
        idempotency_hash: None,
        idempotency_until: None,
        origin: JobOrigin::Api,
        webhook_url: None,
        webhook_secret: None,
        items_total: items,
        items_succeeded: 0,
        items_failed: 0,
        items_cancelled: 0,
        lost_leases: 0,
        cancel_requested: false,
        error: None,
        deadline: Some(created_at + SignedDuration::from_hours(7 * 24)),
        paused_until: None,
        paused_reason: None,
        created_at,
        started_at: None,
        finished_at: None,
    }
}

fn items(job: &Job, sites: &[&str]) -> Vec<JobItem> {
    sites
        .iter()
        .zip(0_u64..)
        .map(|(site, seq)| JobItem {
            id: JobItemId::new(),
            job_id: job.id,
            seq,
            state: JobItemState::Queued,
            input: serde_json::json!({ "url": format!("https://{site}/{seq}") }),
            site: Some((*site).to_owned()),
            request_id: None,
            outcome: None,
            output: None,
            error: None,
            not_before: None,
            claims: 0,
            created_at: job.created_at,
            started_at: None,
            finished_at: None,
        })
        .collect()
}

async fn stored(store: &Store, id: JobId) -> Job {
    store.jobs().get(id).await.unwrap().unwrap()
}

#[tokio::test]
async fn a_job_is_stored_with_its_items_or_not_at_all() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    // More items than one statement inserts.
    let sites: Vec<&str> = (0..1203)
        .map(|n| if n % 3 == 0 { "a.example" } else { "b.example" })
        .collect();
    let parent = job(key.id, start, 1203);
    let all = items(&parent, &sites);

    assert_eq!(
        db.store.jobs().create(&parent, &all, start).await.unwrap(),
        Created::New
    );

    assert_eq!(stored(&db.store, parent.id).await, parent);
    let open = db.store.job_items().open(parent.id).await.unwrap();
    assert_eq!(open, all);
    assert_eq!(
        db.store
            .job_items()
            .list(parent.id, Some(1200), 10)
            .await
            .unwrap(),
        all[1201..]
    );

    // An item that cannot be stored leaves no job behind.
    let broken = job(key.id, start, 2);
    let mut twice = items(&broken, &["a.example", "a.example"]);
    twice[1].seq = 0;
    assert!(
        db.store
            .jobs()
            .create(&broken, &twice, start)
            .await
            .unwrap_err()
            .is_conflict()
    );
    assert_eq!(db.store.jobs().get(broken.id).await.unwrap(), None);
}

#[tokio::test]
async fn an_idempotency_key_names_its_job_until_its_time_is_over() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let other = common::api_key("other", &[Scope::Jobs]);
    db.store.api_keys().insert(&other).await.unwrap();
    let start = now();
    let keyed = |api_key_id, at: Timestamp| {
        let mut made = job(api_key_id, at, 1);
        made.idempotency_key = Some("order-17".to_owned());
        made.idempotency_hash = Some([7; 32]);
        made.idempotency_until = Some(at + SignedDuration::from_hours(24));
        made
    };
    let first = keyed(key.id, start);
    let first_items = items(&first, &["a.example"]);
    assert_eq!(
        db.store
            .jobs()
            .create(&first, &first_items, start)
            .await
            .unwrap(),
        Created::New
    );

    // The same key again within the day: the first job, and nothing stored.
    let again = keyed(key.id, start + SignedDuration::from_hours(23));
    let answer = db
        .store
        .jobs()
        .create(
            &again,
            &items(&again, &["a.example"]),
            start + SignedDuration::from_hours(23),
        )
        .await
        .unwrap();
    assert_eq!(answer, Created::Existing(Box::new(first.clone())));
    assert_eq!(db.store.jobs().get(again.id).await.unwrap(), None);
    assert_eq!(
        db.store.job_items().open(again.id).await.unwrap(),
        Vec::new()
    );
    // Another key's use of the same words is its own.
    let theirs = keyed(other.id, start);
    assert_eq!(
        db.store.jobs().create(&theirs, &[], start).await.unwrap(),
        Created::New
    );

    // A day later the key names nothing: a new job, and the old one keeps
    // everything but the key.
    let later = start + SignedDuration::from_hours(24);
    let second = keyed(key.id, later);
    assert_eq!(
        db.store.jobs().create(&second, &[], later).await.unwrap(),
        Created::New
    );
    assert_eq!(
        db.store
            .jobs()
            .find_by_idempotency_key(key.id, "order-17")
            .await
            .unwrap()
            .map(|job| job.id),
        Some(second.id)
    );
    let old = stored(&db.store, first.id).await;
    assert_eq!(old.idempotency_key, None);
    assert_eq!(old.idempotency_hash, Some([7; 32]));
    assert_eq!(db.store.job_items().open(first.id).await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_claim_is_a_lease_that_another_worker_respects_until_it_runs_out() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let jobs = db.store.jobs();
    let first = job(key.id, start, 1);
    let second = job(key.id, start + SignedDuration::from_secs(1), 1);
    let third = job(key.id, start + SignedDuration::from_secs(2), 1);
    for one in [&third, &first, &second] {
        jobs.create(one, &[], start).await.unwrap();
    }
    let (alice, bob) = (Uuid::now_v7(), Uuid::now_v7());
    let at = start + SignedDuration::from_secs(10);
    let lease = at + SignedDuration::from_secs(60);

    // Oldest first, as many as asked for; a queued job is running once
    // claimed.
    let claimed = jobs.claim(alice, at, lease, 2, &[]).await.unwrap();
    assert_eq!(
        claimed.iter().map(|job| job.id).collect::<Vec<_>>(),
        [first.id, second.id]
    );
    assert!(claimed.iter().all(|job| job.state == JobState::Running));
    assert!(claimed.iter().all(|job| job.started_at == Some(at)));
    // What is leased is not there for another worker; the rest is.
    let others = jobs.claim(bob, at, lease, 10, &[]).await.unwrap();
    assert_eq!(
        others.iter().map(|job| job.id).collect::<Vec<_>>(),
        [third.id]
    );
    assert_eq!(
        jobs.claim(bob, at, lease, 10, &[]).await.unwrap(),
        Vec::new()
    );

    // A lease that is renewed holds; one that ran out is anybody's.
    let renewed = jobs
        .renew(
            Lease::new(first.id, alice),
            lease + SignedDuration::from_secs(60),
            PATIENCE,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(renewed.id, first.id);
    let after_lease = lease + SignedDuration::from_secs(1);
    // But not its own holder's, which names what it works (F407).
    let held = [second.id, third.id];
    let own = jobs.claim(bob, after_lease, after_lease, 10, &held).await;
    assert_eq!(own.unwrap(), Vec::new());
    let taken = jobs
        .claim(
            bob,
            after_lease,
            after_lease + SignedDuration::from_secs(60),
            10,
            &[],
        )
        .await
        .unwrap();
    // The one the first worker let go of, and the second worker's own,
    // whose lease it did not renew either.
    assert_eq!(
        taken.iter().map(|job| job.id).collect::<Vec<_>>(),
        [second.id, third.id]
    );
    // It started when it first started.
    assert_eq!(taken[0].started_at, Some(at));
    // The worker that lost it is told so when it renews, and when it
    // gives it back.
    assert_eq!(
        jobs.renew(
            Lease::new(second.id, alice),
            after_lease + SignedDuration::from_secs(60),
            PATIENCE
        )
        .await
        .unwrap(),
        None
    );
    assert!(
        jobs.release(Lease::new(second.id, alice), None)
            .await
            .unwrap_err()
            .is_lease_lost()
    );

    // Given back, a job is free at once.
    jobs.release(Lease::new(first.id, alice), None)
        .await
        .unwrap();
    let back = jobs
        .claim(
            bob,
            after_lease,
            after_lease + SignedDuration::from_secs(60),
            10,
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        back.iter().map(|job| job.id).collect::<Vec<_>>(),
        [first.id]
    );
}

/// F434: a claim that follows a lease that ran out counts a lost worker, one
/// that follows a give-back does not. An item that ends starts the count anew,
/// until it has come to what ends the job.
#[tokio::test]
async fn a_claim_counts_the_worker_that_was_lost_before_it() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let jobs = db.store.jobs();
    let parent = job(key.id, start, 4);
    let all = items(&parent, &["a.example"; 4]);
    jobs.create(&parent, &all, start).await.unwrap();
    // Every claim is a minute after the one before, whose lease is over.
    let minute = std::cell::Cell::new(0);
    let claim = |over: bool| {
        minute.set(minute.get() + 1);
        let at = start + SignedDuration::from_mins(minute.get());
        let (token, until) = (Uuid::now_v7(), at + SignedDuration::from_secs(30));
        let jobs = db.store.jobs();
        async move {
            let got = if over {
                jobs.claim_over(token, at, until, 5, &[]).await
            } else {
                jobs.claim(token, at, until, 5, &[]).await
            };
            let [job] = got.unwrap().try_into().unwrap();
            (Lease::new(job.id, token), job.lost_leases)
        }
    };
    let ends = |held: Lease, item: &JobItem| {
        let mut item = item.clone();
        item.state = JobItemState::Failed;
        item.finished_at = Some(start);
        let repo = db.store.job_items();
        async move { repo.finish(held, &item).await.unwrap().lost_leases }
    };

    // Given back on purpose, as often as may be: by a stop, for a wait.
    let (mut held, lost) = claim(false).await;
    assert_eq!(lost, 0, "the first claim follows nobody");
    for _ in 0..2 * Job::MAX_LOST_LEASES {
        jobs.release(held, None).await.unwrap();
        (held, _) = claim(false).await;
        let wait = Some((start, "domain_paused"));
        jobs.release(held, wait).await.unwrap();
        let lost;
        (held, lost) = claim(false).await;
        assert_eq!(lost, 0);
    }

    // Lost; a give-back in between says nothing of the ones before.
    for n in 1..Job::MAX_LOST_LEASES {
        let lost;
        (held, lost) = claim(false).await;
        assert_eq!(lost, n);
        jobs.release(held, None).await.unwrap();
        let lost;
        (held, lost) = claim(false).await;
        assert_eq!(lost, n);
    }
    assert_eq!(ends(held, &all[0]).await, 0, "an item ended");
    let (held, lost) = claim(false).await;
    assert_eq!(lost, 1);
    assert_eq!(ends(held, &all[0]).await, 1, "it had ended before");
    // Those that wait end together, and count as one that ends.
    let repo = db.store.job_items();
    assert!(repo.start(held, all[1].id, None, start).await.unwrap());
    let own = HashMap::new();
    for left in [0, 1] {
        let (held, lost) = claim(false).await;
        assert_eq!(lost, 2 - left);
        let ended = repo
            .end_queued(held, JobItemState::Failed, None, &own, start)
            .await
            .unwrap();
        assert_eq!(ended.lost_leases, left, "none waits the second time");
    }
    for n in 2..Job::MAX_LOST_LEASES {
        assert_eq!(claim(false).await.1, n);
    }
    // The job is to be ended now: what ends of it on the way changes nothing.
    let (held, lost) = claim(false).await;
    assert_eq!(lost, Job::MAX_LOST_LEASES);
    assert_eq!(ends(held, &all[1]).await, Job::MAX_LOST_LEASES);
    assert_eq!(claim(false).await.1, Job::MAX_LOST_LEASES + 1);
    // So does the claim that ends a job that is over.
    jobs.request_cancel(parent.id).await.unwrap();
    assert_eq!(claim(true).await.1, Job::MAX_LOST_LEASES + 2);
}

/// F466: a job whose row cannot be read takes nothing from those claimed with
/// it. The log names it at each claim that meets it, once a lease, and it
/// counts no lost worker, so that it is worked as any other once it reads.
#[tokio::test]
async fn a_job_that_cannot_be_read_is_left_out_of_the_claim() {
    let (log, _logging) = Log::start();
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let jobs = db.store.jobs();
    let broken = job(key.id, start, 1);
    let first = job(key.id, start + SignedDuration::from_secs(1), 1);
    let second = job(key.id, start + SignedDuration::from_secs(2), 1);
    for one in [&second, &broken, &first] {
        jobs.create(one, &[], start).await.unwrap();
    }
    // As a later version may write it, on its last chance.
    let pool = db.store.pool();
    for change in [
        "ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check",
        "UPDATE jobs SET kind = 'unheard_of', lost_leases = 4 \
         WHERE created_at = (SELECT min(created_at) FROM jobs)",
    ] {
        sqlx::query(change).execute(pool).await.unwrap();
    }
    let told = || {
        let id = broken.id.to_string();
        log.lines().iter().filter(|line| line.contains(&id)).count()
    };

    let mut at = start + SignedDuration::from_secs(10);
    let until = |at: Timestamp| at + SignedDuration::from_mins(1);
    let worker = Uuid::now_v7();
    // Nor does it take the only place of a claim from them.
    let mut ids: Vec<JobId> = Vec::new();
    for expected in [first.id, second.id] {
        let claimed = jobs.claim(worker, at, until(at), 1, &ids).await.unwrap();
        let claimed: Vec<JobId> = claimed.iter().map(|job| job.id).collect();
        assert_eq!(claimed, [expected]);
        ids.push(expected);
        assert_eq!(told(), 1);
    }

    // Each lease has one claim that meets it, also the one for jobs that are
    // over, and none counts.
    for turn in 0..2 * Job::MAX_LOST_LEASES {
        let over = turn >= Job::MAX_LOST_LEASES;
        if turn == Job::MAX_LOST_LEASES {
            let cancel = "UPDATE jobs SET cancel_requested = true WHERE id = $1";
            let cancel = sqlx::query(cancel).bind(broken.id.as_uuid());
            cancel.execute(pool).await.unwrap();
        }
        for later in [SignedDuration::from_secs(30), SignedDuration::from_secs(31)] {
            at += later;
            let worker = Uuid::now_v7();
            let claimed = if over {
                jobs.claim_over(worker, at, until(at), 5, &ids).await
            } else {
                jobs.claim(worker, at, until(at), 5, &ids).await
            };
            assert_eq!(claimed.unwrap(), Vec::new());
        }
        assert_eq!(told(), 2 + usize::try_from(turn).unwrap());
    }
    let row: (Option<Uuid>, Option<jiff_sqlx::Timestamp>, i32) =
        sqlx::query_as("SELECT worker, lease_until, lost_leases FROM jobs WHERE id = $1")
            .bind(broken.id.as_uuid())
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(row, (None, Some(until(at).to_sqlx()), 0));

    // The claim of the jobs that are over gives its only place to another too.
    at = until(at);
    // A lease that is over at once puts none out of the way: met once.
    let before = told();
    let claimed = jobs.claim_over(worker, at, at, 1, &ids).await.unwrap();
    assert_eq!((claimed.len(), told()), (0, before + 1));
    let claimed = jobs.claim(worker, at, at, 1, &ids).await.unwrap();
    assert_eq!((claimed.len(), told()), (0, before + 2));
    let over = "UPDATE jobs SET cancel_requested = true, worker = NULL, lease_until = NULL
                WHERE id = $1";
    let over = sqlx::query(over).bind(second.id.as_uuid());
    over.execute(pool).await.unwrap();
    let claimed = jobs.claim_over(worker, at, until(at), 1, &[first.id]).await;
    let claimed: Vec<JobId> = claimed.unwrap().iter().map(|job| job.id).collect();
    assert_eq!(claimed, [second.id]);

    sqlx::query("UPDATE jobs SET kind = 'batch', cancel_requested = false")
        .execute(pool)
        .await
        .unwrap();
    at = until(at);
    let claimed = jobs.claim(worker, at, until(at), 5, &ids).await.unwrap();
    let read: Vec<_> = claimed
        .iter()
        .map(|job| (job.id, job.lost_leases))
        .collect();
    assert_eq!(read, [(broken.id, 0)]);
}

/// One server after the other over the same jobs, each killed by what one of
/// them does.
struct Killed<'a> {
    store: &'a Store,
    at: Timestamp,
    held: Vec<(JobId, Lease)>,
}

impl Killed<'_> {
    /// What a server that works `held` takes up now, with the counts.
    async fn claims(&mut self, limit: u32) -> Vec<(JobId, u32)> {
        let token = Uuid::now_v7();
        let held: Vec<JobId> = self.held.iter().map(|(job, _)| *job).collect();
        let until = self.at + SignedDuration::from_hours(1);
        let claimed = self
            .store
            .jobs()
            .claim(token, self.at, until, limit, &held)
            .await
            .unwrap();
        for job in &claimed {
            self.held.push((job.id, Lease::new(job.id, token)));
        }
        claimed
            .iter()
            .map(|job| (job.id, job.lost_leases))
            .collect()
    }

    /// The server is gone, and its leases run out.
    fn killed(&mut self) {
        self.held.clear();
        self.at += SignedDuration::from_hours(2);
    }

    /// An item of a job that is worked ends.
    async fn gets_on(&self, job: JobId) {
        let repo = self.store.job_items();
        let mut item = repo.open(job).await.unwrap().remove(0);
        item.state = JobItemState::Succeeded;
        item.finished_at = Some(self.at);
        let (_, lease) = self.held.iter().find(|(held, _)| *held == job).unwrap();
        assert_eq!(repo.finish(*lease, &item).await.unwrap().lost_leases, 0);
    }

    /// A job that is worked is over.
    async fn ends(&mut self, job: JobId) {
        let place = self.held.iter().position(|(held, _)| *held == job).unwrap();
        let (_, lease) = self.held.remove(place);
        let jobs = self.store.jobs();
        jobs.finish(lease, JobState::Succeeded, None, self.at)
            .await
            .unwrap();
    }

    /// A job that is worked is given back until `until`.
    async fn waits(&mut self, job: JobId, until: Timestamp) {
        let place = self.held.iter().position(|(held, _)| *held == job).unwrap();
        let (_, lease) = self.held.remove(place);
        let wait = Some((until, "domain_paused"));
        self.store.jobs().release(lease, wait).await.unwrap();
    }

    /// What waits for which job now.
    async fn held_back(&self) -> Option<(JobId, u64)> {
        let held: Vec<JobId> = self.held.iter().map(|(job, _)| *job).collect();
        self.store.jobs().held_back(self.at, &held).await.unwrap()
    }
}

/// F449: a job that kills its server each time ends none of the three beside
/// it, whether it was there first or last, whether they had lost a worker
/// before, and however many other pages of it end before each kill, which start
/// its own count anew.
#[tokio::test]
async fn a_job_that_kills_its_server_ends_none_of_those_beside_it() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    for (place, before, others) in [
        (0, 0, 0),
        (3, 0, 0),
        (0, 1, 0),
        (3, 1, 0),
        (0, 0, 3),
        (3, 0, 3),
        (0, 0, 8),
        (3, 0, 8),
    ] {
        let case = format!("at {place}, {before} lost before, {others} other pages");
        let start = now();
        let mut ids = Vec::new();
        for n in 0..4 {
            let pages = if n == place { others + 1 } else { 1 };
            let sites = vec!["a.example"; pages];
            let created = start + SignedDuration::from_secs(i64::try_from(n).unwrap());
            let mut parent = job(key.id, created, u32::try_from(pages).unwrap());
            if n != place {
                parent.lost_leases = before;
            }
            let all = items(&parent, &sites);
            db.store.jobs().create(&parent, &all, start).await.unwrap();
            sqlx::query("UPDATE jobs SET lost_leases = $2 WHERE id = $1")
                .bind(parent.id.as_uuid())
                .bind(i32::try_from(parent.lost_leases).unwrap())
                .execute(db.store.pool())
                .await
                .unwrap();
            ids.push(parent.id);
        }
        let bad = ids[place];
        let mut server = Killed {
            store: &db.store,
            at: start + SignedDuration::from_mins(1),
            held: Vec::new(),
        };
        let mut kills = 0;
        let mut done = 0;
        let mut left = others;
        loop {
            assert!(kills < 20, "{case}: it goes on for ever");
            let claimed = server.claims(8).await;
            if claimed.contains(&(bad, Job::MAX_LOST_LEASES)) {
                server.ends(bad).await;
                // Those it kept waiting get on one by one.
                continue;
            }
            for (job, lost) in claimed {
                assert!(lost < Job::MAX_LOST_LEASES, "{case}: {job} is ended");
            }
            if server.held.iter().any(|(job, _)| *job == bad) {
                if left > 0 {
                    left -= 1;
                    server.gets_on(bad).await;
                    // It looks as sound as any other now.
                    for (job, lost) in server.claims(8).await {
                        assert!(lost < Job::MAX_LOST_LEASES, "{case}: {job} is ended");
                    }
                }
                server.killed();
                kills += 1;
            } else if let Some((job, _)) = server.held.first().copied() {
                // Without it a page is read to its end.
                server.ends(job).await;
                done += 1;
            } else {
                break;
            }
        }
        assert_eq!(done, 3, "{case}");
        assert_eq!(stored(&db.store, bad).await.lost_leases, 5, "{case}");
        // The first claim after a page that ended counts one already.
        let expected = if others > 0 { others + 4 } else { 5 };
        assert_eq!(kills, expected, "{case}");
    }
}

/// F449: jobs on their last chance are worked one after the other, before any
/// that waits for a place, with new jobs arriving all the time; one that is
/// given back keeps nobody waiting, and comes after the next.
#[tokio::test]
async fn jobs_on_their_last_chance_take_turns() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let new = async |seconds: i64, lost: u32| {
        let parent = job(key.id, start + SignedDuration::from_secs(seconds), 2);
        let all = items(&parent, &["a.example"; 2]);
        db.store.jobs().create(&parent, &all, start).await.unwrap();
        sqlx::query("UPDATE jobs SET lost_leases = $2 WHERE id = $1")
            .bind(parent.id.as_uuid())
            .bind(i32::try_from(lost).unwrap())
            .execute(db.store.pool())
            .await
            .unwrap();
        parent.id
    };
    let last = Job::LAST_CHANCE;
    let sound = new(0, 0).await;
    let fell = [new(1, 1).await, new(2, 3).await];
    let turns = [new(3, last).await, new(4, last).await, new(5, last).await];
    let mut server = Killed {
        store: &db.store,
        at: start + SignedDuration::from_mins(1),
        held: Vec::new(),
    };

    // With one place the first turn goes before what is older.
    assert_eq!(server.claims(1).await, [(turns[0], last)]);
    assert_eq!(server.held_back().await, Some((turns[0], 4)));
    assert_eq!(server.claims(5).await, [(sound, 0)], "none that fell");
    // It waits for its site: the next has its turn, and the first is back
    // before that is over.
    let back = server.at + SignedDuration::from_mins(1);
    server.waits(turns[0], back).await;
    let newer = new(6, 0).await;
    assert_eq!(server.claims(1).await, [(turns[1], last)]);
    server.at = back;
    assert_eq!(server.claims(5).await, [(newer, 0)]);
    assert_eq!(server.held_back().await, Some((turns[1], 4)));
    // An item of it ends: it is as any other, and the first is the next.
    server.gets_on(turns[1]).await;
    assert_eq!(server.claims(5).await, [(turns[0], last)]);
    server.gets_on(turns[0]).await;
    let newest = new(7, 0).await;
    let expected = [(turns[2], last), (newest, 0)];
    assert_eq!(server.claims(5).await, expected);
    assert_eq!(server.claims(5).await, [], "with none after it as well");
    // All of them wait: those that fell run meanwhile.
    let back = server.at + SignedDuration::from_mins(1);
    server.waits(turns[2], back).await;
    assert_eq!(server.held_back().await, None);
    assert_eq!(server.claims(1).await, [(fell[0], 1)]);
    // It is back, and waits until the one that fell has got on; no other that
    // fell goes before it.
    server.at = back;
    assert_eq!(server.claims(5).await, []);
    assert_eq!(server.held_back().await, Some((turns[2], 1)));
    server.gets_on(fell[0]).await;
    assert_eq!(server.claims(5).await, [(turns[2], last)]);

    // Another server has a turn of its own to give.
    let mine = std::mem::take(&mut server.held);
    assert_eq!(server.claims(5).await, [(fell[1], 3)]);
    server.held = mine;
    assert_eq!(server.held_back().await, None);
    // One that waits for a turn is known when no other does.
    let back = server.at + SignedDuration::from_mins(1);
    server.waits(turns[2], back).await;
    let late = new(8, 2).await;
    assert_eq!(server.claims(5).await, [(late, 2)]);
    server.at = back;
    assert_eq!(server.claims(5).await, []);
    assert_eq!(server.held_back().await, Some((turns[2], 0)));
}

/// F449: a job that lost five workers and more is only to be ended, and even
/// so it is neither claimed beside one on its last chance nor that one beside
/// it. Those on their last chance go first.
#[tokio::test]
async fn a_job_that_is_to_be_ended_runs_beside_none_on_its_last_chance() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let mut ids = Vec::new();
    for (n, lost) in [(0, 7), (1, 5), (2, 4), (3, 4), (4, 1), (5, 0)] {
        let parent = job(key.id, start + SignedDuration::from_secs(n), 1);
        let all = items(&parent, &["a.example"]);
        db.store.jobs().create(&parent, &all, start).await.unwrap();
        sqlx::query("UPDATE jobs SET lost_leases = $2 WHERE id = $1")
            .bind(parent.id.as_uuid())
            .bind(lost)
            .execute(db.store.pool())
            .await
            .unwrap();
        ids.push(parent.id);
    }
    let mut server = Killed {
        store: &db.store,
        at: start + SignedDuration::from_mins(1),
        held: Vec::new(),
    };
    assert_eq!(server.claims(5).await, [(ids[2], 4), (ids[5], 0)]);
    for (ended, next, waiting) in [
        ((2, 4), Some((3, 4)), 3),
        ((3, 4), Some((1, 5)), 2),
        ((1, 5), Some((0, 7)), 1),
        ((0, 7), None, 0),
    ] {
        let (ended, next): ((usize, i32), Option<(usize, u32)>) = (ended, next);
        assert_eq!(server.claims(5).await, [], "{ended:?} is worked");
        server.ends(ids[ended.0]).await;
        if let Some((next, lost)) = next {
            assert_eq!(server.claims(5).await, [(ids[next], lost)]);
            assert_eq!(server.held_back().await, Some((ids[next], waiting)));
        }
    }
    assert_eq!(server.claims(5).await, [(ids[4], 1)]);
}

/// F449: a job that is over is claimed beside any other, since nothing more of
/// it is asked for. One that is over while it is worked counts until it has
/// ended: its page under way is finished.
#[tokio::test]
async fn a_job_that_is_over_waits_for_no_turn() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let mut ids = Vec::new();
    for (n, lost) in [(0, 4), (1, 4), (2, 4), (3, 1)] {
        let mut parent = job(key.id, start + SignedDuration::from_secs(n), 1);
        if n == 0 {
            parent.deadline = Some(start + SignedDuration::from_secs(1));
        }
        let all = items(&parent, &["a.example"]);
        db.store.jobs().create(&parent, &all, start).await.unwrap();
        sqlx::query("UPDATE jobs SET lost_leases = $2 WHERE id = $1")
            .bind(parent.id.as_uuid())
            .bind(lost)
            .execute(db.store.pool())
            .await
            .unwrap();
        ids.push(parent.id);
    }
    db.store.jobs().request_cancel(ids[1]).await.unwrap();
    let mut server = Killed {
        store: &db.store,
        at: start + SignedDuration::from_mins(1),
        held: Vec::new(),
    };
    let first = [(ids[0], 4), (ids[1], 4), (ids[2], 4)];
    assert_eq!(server.claims(5).await, first);
    db.store.jobs().request_cancel(ids[2]).await.unwrap();
    assert_eq!(server.held_back().await, Some((ids[0], 1)));
    for id in &ids[..3] {
        assert_eq!(server.claims(5).await, [], "{id} is worked");
        server.ends(*id).await;
    }
    assert_eq!(server.claims(5).await, [(ids[3], 1)]);
}

/// F434: a fetch that is carried on as a job is held from its first moment,
/// and its first claim follows whoever carried it.
#[tokio::test]
async fn a_carried_jobs_first_claim_counts_the_carrier_that_was_lost() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let jobs = db.store.jobs();
    let parent = job(key.id, start, 1);
    let all = items(&parent, &["a.example"]);
    jobs.create_leased(&parent, &all, start, Uuid::now_v7(), start)
        .await
        .unwrap();
    let at = start + SignedDuration::from_mins(1);
    let claimed = jobs.claim(Uuid::now_v7(), at, at, 1, &[]).await.unwrap();
    assert_eq!(claimed[0].lost_leases, 1);
}

#[tokio::test]
async fn two_workers_claiming_at_once_never_get_the_same_job() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    for n in 0..40 {
        let one = job(key.id, start + SignedDuration::from_millis(n), 0);
        db.store.jobs().create(&one, &[], start).await.unwrap();
    }
    let at = start + SignedDuration::from_secs(5);
    let claim = |worker: Uuid| {
        let store = db.store.clone();
        async move {
            let mut mine = Vec::new();
            loop {
                let got = store
                    .jobs()
                    .claim(worker, at, at + SignedDuration::from_secs(60), 3, &[])
                    .await
                    .unwrap();
                if got.is_empty() {
                    return mine;
                }
                mine.extend(got.into_iter().map(|job| job.id));
            }
        }
    };

    let (a, b, c) = tokio::join!(
        tokio::spawn(claim(Uuid::now_v7())),
        tokio::spawn(claim(Uuid::now_v7())),
        tokio::spawn(claim(Uuid::now_v7())),
    );

    let mut all: Vec<JobId> = [a.unwrap(), b.unwrap(), c.unwrap()].concat();
    assert_eq!(all.len(), 40);
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), 40);
}

#[tokio::test]
async fn a_paused_job_is_left_alone_until_what_it_waits_for_is_over() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let jobs = db.store.jobs();
    let waiting = job(key.id, start, 1);
    jobs.create(&waiting, &[], start).await.unwrap();
    let worker = Uuid::now_v7();
    let lease = |at: Timestamp| at + SignedDuration::from_secs(60);
    assert_eq!(
        jobs.claim(worker, start, lease(start), 1, &[])
            .await
            .unwrap()
            .len(),
        1
    );

    // Everything left of it waits for a paused site: given back paused.
    let until = start + SignedDuration::from_mins(30);
    jobs.release(
        Lease::new(waiting.id, worker),
        Some((until, "domain_paused")),
    )
    .await
    .unwrap();
    let paused = stored(&db.store, waiting.id).await;
    assert_eq!(paused.state, JobState::Paused);
    assert_eq!(paused.paused_until, Some(until));
    assert_eq!(paused.paused_reason.as_deref(), Some("domain_paused"));

    let early = start + SignedDuration::from_mins(29);
    assert_eq!(
        jobs.claim(worker, early, lease(early), 1, &[])
            .await
            .unwrap(),
        []
    );
    // A cancel is a reason to look at it before its time.
    let cancelled = jobs.request_cancel(waiting.id).await.unwrap().unwrap();
    assert!(cancelled.cancel_requested);
    let taken = jobs
        .claim(worker, early, lease(early), 1, &[])
        .await
        .unwrap();
    assert_eq!(taken.len(), 1);
    // It is still paused until its worker says otherwise.
    assert_eq!(taken[0].state, JobState::Paused);
    jobs.set_paused(Lease::new(waiting.id, worker), None)
        .await
        .unwrap();
    let running = stored(&db.store, waiting.id).await;
    assert_eq!(
        (running.state, running.paused_until, running.paused_reason),
        (JobState::Running, None, None)
    );
    jobs.set_paused(
        Lease::new(waiting.id, worker),
        Some((until, "bandwidth_exhausted")),
    )
    .await
    .unwrap();
    assert_eq!(stored(&db.store, waiting.id).await.state, JobState::Paused);

    // Its time, and its deadline, each end the wait.
    let another = job(key.id, start, 1);
    jobs.create(&another, &[], start).await.unwrap();
    assert_eq!(
        jobs.claim(worker, start, lease(start), 5, &[])
            .await
            .unwrap()
            .len(),
        1
    );
    jobs.release(
        Lease::new(another.id, worker),
        Some((start + SignedDuration::from_hours(30 * 24), "no_persona")),
    )
    .await
    .unwrap();
    let at_deadline = start + SignedDuration::from_hours(7 * 24);
    let due = jobs
        .claim(Uuid::now_v7(), at_deadline, lease(at_deadline), 5, &[])
        .await
        .unwrap();
    assert!(due.iter().any(|job| job.id == another.id));
    // No such job: nothing to cancel.
    assert_eq!(jobs.request_cancel(JobId::new()).await.unwrap(), None);
}

/// F109, F321: what nobody works and nothing is fetched for any more, a
/// cancelled job and one past its deadline, is claimed apart from the rest.
#[tokio::test]
async fn a_job_that_is_over_is_claimed_apart_when_nobody_works_it() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let jobs = db.store.jobs();
    let lease = start + SignedDuration::from_secs(60);
    let due = |minutes: i64| {
        let mut one = job(key.id, start + SignedDuration::from_secs(minutes), 1);
        one.deadline = Some(start + SignedDuration::from_mins(minutes));
        one
    };
    let (worked, paused, queued, cancelled, open) = (due(1), due(2), due(3), due(60), due(61));
    let endless = Job {
        deadline: None,
        ..due(62)
    };
    jobs.create(&worked, &[], start).await.unwrap();
    let holder = Uuid::now_v7();
    let held = jobs.claim(holder, start, lease, 1, &[]).await.unwrap();
    assert_eq!(held.len(), 1);
    jobs.create(&paused, &[], start).await.unwrap();
    let first = Uuid::now_v7();
    assert_eq!(
        jobs.claim(first, start, lease, 1, &[]).await.unwrap().len(),
        1
    );
    jobs.release(
        Lease::new(paused.id, first),
        Some((start + SignedDuration::from_hours(24), "no_persona")),
    )
    .await
    .unwrap();
    for one in [&queued, &cancelled, &open, &endless] {
        jobs.create(one, &[], start).await.unwrap();
    }
    jobs.request_cancel(cancelled.id).await.unwrap().unwrap();

    let ids = |taken: Vec<Job>| taken.iter().map(|job| job.id).collect::<Vec<_>>();
    let over = async |at: Timestamp, limit: u32| {
        let until = at + SignedDuration::from_mins(3);
        ids(jobs
            .claim_over(Uuid::now_v7(), at, until, limit, &[])
            .await
            .unwrap())
    };
    // The one a worker holds is its worker's until the lease ran out.
    jobs.renew(
        Lease::new(worked.id, holder),
        start + SignedDuration::from_mins(5),
        PATIENCE,
    )
    .await
    .unwrap()
    .unwrap();
    // The cancel is seen at once, a deadline when it comes and not before.
    assert_eq!(over(start, 5).await, [cancelled.id]);
    let second = start + SignedDuration::from_mins(2);
    assert_eq!(over(second - SignedDuration::from_millis(1), 5).await, []);
    assert_eq!(over(second, 5).await, [paused.id]);
    let last = start + SignedDuration::from_mins(5);
    // None that the server that claims works itself (F407).
    let held = [worked.id, paused.id, queued.id, cancelled.id];
    let own = jobs.claim_over(Uuid::now_v7(), last, last, 5, &held).await;
    assert_eq!(own.unwrap(), Vec::new());
    // The oldest first, as many as asked for.
    assert_eq!(over(last, 1).await, [worked.id]);
    assert_eq!(over(last, 1).await, [paused.id]);
    assert_eq!(over(last, 5).await, [queued.id, cancelled.id]);
    // A queued job is running once it is taken up.
    let state = async |job: &Job| stored(&db.store, job.id).await.state;
    assert_eq!(state(&queued).await, JobState::Running);
    assert_eq!(state(&open).await, JobState::Queued);
    assert_eq!(state(&endless).await, JobState::Queued);
}

/// F706: a job that is claimed only to be ended never began, whichever claim
/// takes it: one that had begun keeps when, and one that is worked begins.
#[tokio::test]
async fn a_job_that_is_claimed_to_be_ended_does_not_begin() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let off = common::api_key("off", &[Scope::Jobs]);
    db.store.api_keys().insert(&off).await.unwrap();
    let start = now();
    let jobs = db.store.jobs();
    let at = start + SignedDuration::from_hours(1);
    let until = at + SignedDuration::from_mins(1);
    for apart in [false, true] {
        let began = job(key.id, start, 1);
        jobs.create(&began, &[], start).await.unwrap();
        let first = Uuid::now_v7();
        let taken = jobs.claim(first, start, until, 5, &[]).await.unwrap();
        assert_eq!(taken.len(), 1);
        jobs.release(Lease::new(began.id, first), None)
            .await
            .unwrap();
        let cancelled = job(key.id, start, 1);
        let expired = Job {
            deadline: Some(at),
            ..job(key.id, start, 1)
        };
        let disabled = job(off.id, start, 1);
        let endless = Job {
            deadline: None,
            ..job(key.id, start, 1)
        };
        for one in [&cancelled, &expired, &disabled, &endless] {
            jobs.create(one, &[], start).await.unwrap();
        }
        for one in [&began, &cancelled] {
            jobs.request_cancel(one.id).await.unwrap().unwrap();
        }
        let set = db.store.api_keys().set_disabled(off.id, Some(start)).await;
        assert!(set.is_ok());

        let worker = Uuid::now_v7();
        if apart {
            jobs.claim_over(worker, at, until, 9, &[]).await.unwrap();
        }
        jobs.claim(worker, at, until, 9, &[]).await.unwrap();

        for (job, started) in [
            (&began, Some(start)),
            (&cancelled, None),
            (&expired, None),
            (&disabled, None),
            (&endless, Some(at)),
        ] {
            let kept = stored(&db.store, job.id).await;
            assert_eq!(kept.state, JobState::Running);
            assert_eq!(kept.started_at, started, "apart: {apart}");
        }
        // Taken by the command that ends the flows of a restored backup.
        let flow = job(key.id, start, 1);
        jobs.create(&flow, &[], start).await.unwrap();
        jobs.take(Lease::new(flow.id, worker), until).await.unwrap();
        assert_eq!(stored(&db.store, flow.id).await.started_at, None);
    }
}

/// A run that failed inside is given its time before the next, past the
/// deadline too: past the limit nothing else would hold it back.
#[tokio::test]
async fn a_job_that_is_over_waits_after_a_run_that_failed() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let jobs = db.store.jobs();
    let mut one = job(key.id, start, 1);
    one.deadline = Some(start);
    jobs.create(&one, &[], start).await.unwrap();
    let over = async |worker: Uuid, at: Timestamp| {
        let taken = jobs.claim_over(worker, at, at + SignedDuration::from_mins(1), 5, &[]);
        taken.await.unwrap().len()
    };
    let worker = Uuid::now_v7();
    assert_eq!(over(worker, start).await, 1);
    let again = start + SignedDuration::from_secs(30);
    jobs.release(Lease::new(one.id, worker), Some((again, "error")))
        .await
        .unwrap();
    assert_eq!(
        over(worker, again - SignedDuration::from_millis(1)).await,
        0
    );
    assert_eq!(over(worker, again).await, 1);
}

/// F362: as past the limit, so with a free place: the wait after a run that
/// failed inside holds for a job that is late and for one that was
/// cancelled. What a job waits for otherwise ends with either.
#[tokio::test]
async fn a_run_that_failed_is_not_repeated_at_once_for_a_job_that_is_over() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let jobs = db.store.jobs();
    let again = start + SignedDuration::from_secs(30);
    let worker = Uuid::now_v7();
    let claimed = async |at: Timestamp| {
        let taken = jobs.claim(worker, at, at + SignedDuration::from_mins(1), 5, &[]);
        taken
            .await
            .unwrap()
            .iter()
            .map(|job| job.id)
            .collect::<Vec<_>>()
    };
    let mut late = job(key.id, start, 1);
    late.deadline = Some(start);
    let mut cancelled = job(key.id, start + SignedDuration::from_secs(1), 1);
    cancelled.cancel_requested = true;
    for one in [&late, &cancelled] {
        jobs.create(one, &[], start).await.unwrap();
    }
    for (reason, before) in [
        ("no_persona", vec![late.id, cancelled.id]),
        ("error", vec![]),
    ] {
        assert_eq!(claimed(start).await, [late.id, cancelled.id], "{reason}");
        for one in [&late, &cancelled] {
            let held = Lease::new(one.id, worker);
            jobs.release(held, Some((again, reason))).await.unwrap();
        }
        let early = claimed(again - SignedDuration::from_millis(1)).await;
        assert_eq!(early, before, "{reason}");
        for id in early {
            jobs.release(Lease::new(id, worker), None).await.unwrap();
        }
    }
    assert_eq!(claimed(again).await, [late.id, cancelled.id]);
}

/// F520: a cancel ends the wait after a run that failed inside, and once only:
/// after another such run the job waits its time, however often it is asked for.
/// What a job waits for otherwise is left as it is.
#[tokio::test]
async fn a_cancel_ends_the_wait_after_a_run_that_failed_once() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let jobs = db.store.jobs();
    let again = start + SignedDuration::from_secs(30);
    let worker = Uuid::now_v7();
    let claimed = async |over: bool| {
        let until = start + SignedDuration::from_mins(1);
        let taken = if over {
            jobs.claim_over(worker, start, until, 5, &[]).await
        } else {
            jobs.claim(worker, start, until, 5, &[]).await
        };
        taken.unwrap().len()
    };
    for (reason, over) in [("error", true), ("error", false), ("no_persona", true)] {
        let one = job(key.id, start, 1);
        jobs.create(&one, &[], start).await.unwrap();
        assert_eq!(claimed(false).await, 1);
        let held = Lease::new(one.id, worker);
        jobs.release(held, Some((again, reason))).await.unwrap();
        assert_eq!(claimed(over).await, 0, "{reason}");

        let asked = jobs.request_cancel(one.id).await.unwrap().unwrap();
        assert!(asked.cancel_requested);
        assert_eq!(asked.paused_reason.as_deref(), Some(reason));
        let left = (reason != "error").then_some(again);
        assert_eq!(asked.paused_until, left, "{reason}");
        assert_eq!(claimed(over).await, 1, "{reason}");

        jobs.release(held, Some((again, "error"))).await.unwrap();
        let asked = jobs.request_cancel(one.id).await.unwrap().unwrap();
        assert_eq!(asked.paused_until, Some(again));
        assert_eq!(claimed(over).await, 0, "{reason}");
    }
}

/// F519: a job of a disabled key that nobody works is over, as a cancelled one
/// is: either claim takes it at once, and it keeps no other job waiting.
#[tokio::test]
async fn a_waiting_job_of_a_disabled_key_is_claimed_as_one_that_is_over() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let off = common::api_key("off", &[Scope::Jobs]);
    db.store.api_keys().insert(&off).await.unwrap();
    let start = now();
    let jobs = db.store.jobs();
    let made = |key: ApiKeyId, second: i64| job(key, start + SignedDuration::from_secs(second), 1);
    let (paused, queued) = (made(off.id, 0), made(off.id, 1));
    let (other, fallen) = (made(key.id, 2), made(key.id, 3));
    for one in [&paused, &queued, &other, &fallen] {
        jobs.create(one, &[], start).await.unwrap();
    }
    for id in [paused.id, other.id] {
        sqlx::query(
            "UPDATE jobs SET state = 'paused', paused_reason = 'no_persona',
                    paused_until = now() + interval '1 day' WHERE id = $1",
        )
        .bind(id.as_uuid())
        .execute(db.store.pool())
        .await
        .unwrap();
    }
    for (id, lost) in [(queued.id, 4), (fallen.id, 1)] {
        sqlx::query("UPDATE jobs SET lost_leases = $2 WHERE id = $1")
            .bind(id.as_uuid())
            .bind(lost)
            .execute(db.store.pool())
            .await
            .unwrap();
    }
    let ids = |taken: Vec<Job>| taken.iter().map(|job| job.id).collect::<Vec<_>>();
    // The lease of each claim is over as the next one is made.
    let at = |second: i64| start + SignedDuration::from_secs(second);
    let over = async |now: Timestamp| {
        let taken = jobs.claim_over(Uuid::now_v7(), now, now, 5, &[]);
        ids(taken.await.unwrap())
    };
    assert_eq!(over(start).await, []);
    let kept = async || jobs.held_back(start, &[]).await.unwrap();
    assert_eq!(kept().await, Some((queued.id, 1)));
    let disabled = db.store.api_keys().set_disabled(off.id, Some(start)).await;
    assert!(disabled.unwrap());
    assert_eq!(kept().await, None);

    // Past the limit, and with a place free: there the job of the other key
    // that lost a worker is claimed beside them.
    assert_eq!(over(at(1)).await, [paused.id, queued.id]);
    let taken = jobs.claim(Uuid::now_v7(), at(2), at(2), 5, &[]);
    assert_eq!(ids(taken.await.unwrap()), [paused.id, queued.id, fallen.id]);
}

#[tokio::test]
async fn the_counters_of_a_job_move_with_its_items_and_never_twice() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let parent = job(key.id, start, 5);
    let all = items(
        &parent,
        &[
            "a.example",
            "a.example",
            "b.example",
            "a.example",
            "b.example",
        ],
    );
    db.store.jobs().create(&parent, &all, start).await.unwrap();
    let repo = db.store.job_items();
    let request = common::request(Some(key.id));
    db.store.requests().insert(&request).await.unwrap();
    let held = common::hold(&db.store, parent.id, start).await;

    // Taken up, put back, taken up again.
    assert!(
        repo.start(held, all[0].id, Some(request.id), start)
            .await
            .unwrap()
    );
    let wait_until = start + SignedDuration::from_mins(30);
    assert!(
        repo.defer(held, all[0].id, Some(wait_until), Some("no_persona"))
            .await
            .unwrap()
    );
    let deferred = &repo.open(parent.id).await.unwrap()[0];
    assert_eq!(
        (deferred.state, deferred.not_before, deferred.claims),
        (JobItemState::Queued, Some(wait_until), 1)
    );
    assert_eq!(deferred.request_id, Some(request.id));
    // What it waits for is kept beside its time, until it is taken up.
    assert_eq!(
        repo.waits(parent.id).await.unwrap(),
        HashMap::from([(all[0].id, "no_persona".to_owned())])
    );
    let later = start + SignedDuration::from_mins(31);
    assert!(repo.start(held, all[0].id, None, later).await.unwrap());
    assert_eq!(repo.waits(parent.id).await.unwrap(), HashMap::new());
    let running = &repo.open(parent.id).await.unwrap()[0];
    assert_eq!(
        (running.state, running.not_before, running.claims),
        (JobItemState::Running, None, 2)
    );
    // The request it had is the request it keeps, and it started once.
    assert_eq!(running.request_id, Some(request.id));
    assert_eq!(running.started_at, Some(start));
    assert_eq!(
        repo.find_by_request(request.id)
            .await
            .unwrap()
            .map(|item| item.id),
        Some(all[0].id)
    );

    let mut done = running.clone();
    done.state = JobItemState::Succeeded;
    done.outcome = Some(Outcome::Ok);
    done.finished_at = Some(later);
    let after = repo.finish(held, &done).await.unwrap();
    assert_eq!(
        (
            after.items_succeeded,
            after.items_failed,
            after.items_cancelled
        ),
        (1, 0, 0)
    );
    // Said twice, counted once.
    let again = repo.finish(held, &done).await.unwrap();
    assert_eq!(again.items_succeeded, 1);
    assert_eq!(again.items_pending(), 4);

    let mut failed = all[1].clone();
    failed.state = JobItemState::Failed;
    failed.outcome = Some(Outcome::Forbidden);
    failed.error = Some("forbidden".to_owned());
    failed.finished_at = Some(later);
    let after = repo.finish(held, &failed).await.unwrap();
    assert_eq!((after.items_succeeded, after.items_failed), (1, 1));

    // A cancel ends what waits, and leaves what is being worked.
    assert!(repo.start(held, all[2].id, None, later).await.unwrap());
    let cancelled = repo
        .end_queued(
            held,
            JobItemState::Cancelled,
            Some("cancelled"),
            &HashMap::new(),
            later,
        )
        .await
        .unwrap();
    assert_eq!(cancelled.items_cancelled, 2);
    assert_eq!(cancelled.items_pending(), 1);
    let open = repo.open(parent.id).await.unwrap();
    assert_eq!(
        open.iter().map(|item| item.id).collect::<Vec<_>>(),
        [all[2].id]
    );
    assert_eq!(repo.backlog().await.unwrap(), (0, 1));
    let listed = repo.list(parent.id, None, 10).await.unwrap();
    assert_eq!(
        listed.iter().map(|item| item.state).collect::<Vec<_>>(),
        [
            JobItemState::Succeeded,
            JobItemState::Failed,
            JobItemState::Running,
            JobItemState::Cancelled,
            JobItemState::Cancelled,
        ]
    );
    assert_eq!(listed[3].error.as_deref(), Some("cancelled"));

    // The job ends as its items did.
    let mut last = open[0].clone();
    last.state = JobItemState::Succeeded;
    last.finished_at = Some(later);
    let ended = repo.finish(held, &last).await.unwrap();
    assert_eq!(ended.items_pending(), 0);
    let cancel = db
        .store
        .jobs()
        .request_cancel(parent.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cancel.final_state(), JobState::Cancelled);
    let finished = db
        .store
        .jobs()
        .finish(held, cancel.final_state(), None, later)
        .await
        .unwrap();
    assert_eq!(finished.state, JobState::Cancelled);
    assert_eq!(finished.finished_at, Some(later));
    // Ended once: an ended job is held by nobody.
    assert!(
        db.store
            .jobs()
            .finish(held, JobState::Failed, Some("late"), later)
            .await
            .unwrap_err()
            .is_lease_lost()
    );
    // A job that ended is nobody's to claim, renew or cancel.
    assert_eq!(
        db.store
            .jobs()
            .claim(
                Uuid::now_v7(),
                later,
                later + SignedDuration::from_mins(1),
                5,
                &[]
            )
            .await
            .unwrap(),
        []
    );
    let counts = db.store.jobs().counts().await.unwrap();
    assert_eq!(counts.len(), 1);
    assert_eq!(
        (counts[0].kind, counts[0].state, counts[0].jobs),
        (JobKind::Batch, JobState::Cancelled, 1)
    );
    assert_eq!(Tally::of(JobItemState::Running), Tally::default());
}

/// F374: several items end in one write. A write that the database refuses
/// at the second leaves the first open and the job's counters where they
/// were.
#[tokio::test]
async fn items_that_end_together_end_all_or_none() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let at = now();
    let row = job(key.id, at, 3);
    let all = items(&row, &["a.example", "a.example", "a.example"]);
    db.store.jobs().create(&row, &all, at).await.unwrap();
    let held = common::hold(&db.store, row.id, at).await;
    let ends: Vec<JobItem> = all
        .iter()
        .map(|item| JobItem {
            state: if item.seq == 2 {
                JobItemState::Failed
            } else {
                JobItemState::Succeeded
            },
            finished_at: Some(at),
            ..item.clone()
        })
        .collect();
    for statement in [
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 'refused'; END $$",
        "CREATE TRIGGER refuse BEFORE UPDATE ON job_items
         FOR EACH ROW WHEN (NEW.seq = 1) EXECUTE FUNCTION refuse()",
    ] {
        sqlx::query(statement)
            .execute(db.store.pool())
            .await
            .unwrap();
    }

    let repo = db.store.job_items();
    let why = Some("validation_failed");
    repo.finish_all(held, &ends, why).await.unwrap_err();

    assert_eq!(repo.open(row.id).await.unwrap().len(), 3);
    let open = stored(&db.store, row.id).await;
    assert_eq!((open.items_finished(), open.error), (0, None));

    sqlx::query("DROP TRIGGER refuse ON job_items")
        .execute(db.store.pool())
        .await
        .unwrap();
    let ended = repo.finish_all(held, &ends, why).await.unwrap();
    assert_eq!((ended.items_succeeded, ended.items_failed), (2, 1));
    assert_eq!(ended.error.as_deref(), why);
    assert_eq!(repo.open(row.id).await.unwrap(), []);
    // Said twice, counted once.
    let again = repo.finish_all(held, &ends, None).await.unwrap();
    assert_eq!(again.items_finished(), 3);
}

#[tokio::test]
async fn the_visitors_of_a_job_are_kept_with_it() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let parent = job(key.id, now(), 0);
    db.store.jobs().create(&parent, &[], now()).await.unwrap();

    assert_eq!(
        db.store.jobs().visitors(parent.id).await.unwrap(),
        serde_json::json!({})
    );
    let visitors = serde_json::json!({ "a.example": ["0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e"] });
    let held = common::hold(&db.store, parent.id, now()).await;
    db.store.jobs().set_visitors(held, &visitors).await.unwrap();
    assert_eq!(db.store.jobs().visitors(parent.id).await.unwrap(), visitors);
    assert_eq!(
        db.store.jobs().visitors(JobId::new()).await.unwrap(),
        serde_json::json!({})
    );
}

fn delivery(job: &Job, event: WebhookEvent, origin: &str, at: Timestamp) -> WebhookDelivery {
    WebhookDelivery {
        id: WebhookDeliveryId::new(),
        job_id: job.id,
        event,
        origin: origin.to_owned(),
        body: format!("{{\"type\":\"{event}\"}}"),
        state: DeliveryState::Pending,
        attempts: 0,
        next_attempt_at: Some(at),
        created_at: at,
        finished_at: None,
    }
}

#[tokio::test]
async fn deliveries_are_claimed_one_per_receiver_and_logged_attempt_by_attempt() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let parent = job(key.id, start, 0);
    db.store.jobs().create(&parent, &[], start).await.unwrap();
    let hooks = db.store.webhooks();
    let (app, other) = ("https://hooks.example.org:443", "http://app:3000");
    let first = delivery(&parent, WebhookEvent::JobCompleted, app, start);
    let second = delivery(
        &parent,
        WebhookEvent::JobCompleted,
        app,
        start + SignedDuration::from_secs(1),
    );
    let elsewhere = delivery(
        &parent,
        WebhookEvent::JobFailed,
        other,
        start + SignedDuration::from_secs(2),
    );
    for one in [&first, &second, &elsewhere] {
        hooks.enqueue(one).await.unwrap();
    }
    assert_eq!(hooks.pending().await.unwrap(), (3, Some(start)));
    assert_eq!(hooks.get(first.id).await.unwrap(), Some(first.clone()));

    // Nothing is due before its time.
    let before = start - SignedDuration::from_secs(1);
    assert_eq!(
        hooks
            .claim_due(before, before + SignedDuration::from_secs(30), &[])
            .await
            .unwrap(),
        None
    );
    // The oldest first; a receiver with one in flight is passed over.
    let at = start + SignedDuration::from_secs(5);
    let lease = at + SignedDuration::from_secs(30);
    let one = hooks.claim_due(at, lease, &[]).await.unwrap().unwrap();
    assert_eq!(one.id, first.id);
    let two = hooks
        .claim_due(at, lease, &[app.to_owned()])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(two.id, elsewhere.id);
    assert_eq!(
        hooks
            .claim_due(at, lease, &[app.to_owned(), other.to_owned()])
            .await
            .unwrap(),
        None
    );
    // What is claimed is not claimed again while its lease holds.
    let free = hooks.claim_due(at, lease, &[]).await.unwrap().unwrap();
    assert_eq!(free.id, second.id);
    assert_eq!(hooks.claim_due(at, lease, &[]).await.unwrap(), None);
    hooks.unclaim(second.id).await.unwrap();
    assert_eq!(
        hooks.claim_due(at, lease, &[]).await.unwrap().map(|d| d.id),
        Some(second.id)
    );

    // A failure with a retry: logged, and due again later.
    let retry_at = at + SignedDuration::from_secs(30);
    let failed = WebhookAttempt {
        delivery_id: first.id,
        n: 1,
        started_at: at,
        duration_ms: 120,
        status: Some(503),
        error: None,
    };
    hooks
        .record(&failed, AttemptEnd::Retry(retry_at))
        .await
        .unwrap();
    let waiting = hooks.get(first.id).await.unwrap().unwrap();
    assert_eq!(
        (waiting.state, waiting.attempts, waiting.next_attempt_at),
        (DeliveryState::Pending, 1, Some(retry_at))
    );
    // Then the receiver takes it.
    let delivered = WebhookAttempt {
        delivery_id: first.id,
        n: 2,
        started_at: retry_at,
        duration_ms: 80,
        status: Some(204),
        error: None,
    };
    hooks
        .record(&delivered, AttemptEnd::Delivered)
        .await
        .unwrap();
    let done = hooks.get(first.id).await.unwrap().unwrap();
    assert_eq!(
        (done.state, done.attempts, done.next_attempt_at),
        (DeliveryState::Delivered, 2, None)
    );
    assert_eq!(
        done.finished_at,
        Some(retry_at + SignedDuration::from_millis(80))
    );
    assert_eq!(hooks.attempts(first.id).await.unwrap(), [failed, delivered]);
    // One that never got through.
    let refused = WebhookAttempt {
        delivery_id: elsewhere.id,
        n: 1,
        started_at: at,
        duration_ms: 10_000,
        status: None,
        error: Some("timeout".to_owned()),
    };
    hooks.record(&refused, AttemptEnd::Failed).await.unwrap();
    // A receiver may answer with any status there is (F521).
    let odd = WebhookAttempt {
        delivery_id: second.id,
        n: 1,
        started_at: at,
        duration_ms: 10,
        status: Some(999),
        error: None,
    };
    hooks.record(&odd, AttemptEnd::Failed).await.unwrap();
    assert_eq!(hooks.attempts(second.id).await.unwrap(), [odd]);
    assert_eq!(
        hooks.get(elsewhere.id).await.unwrap().unwrap().state,
        DeliveryState::Failed
    );
    assert_eq!(hooks.attempts(elsewhere.id).await.unwrap(), [refused]);

    let listed = hooks.list_for_job(parent.id, 2).await.unwrap();
    assert_eq!(
        listed.iter().map(|d| d.id).collect::<Vec<_>>(),
        [elsewhere.id, second.id]
    );
    let mut events = hooks.events_of(parent.id).await.unwrap();
    events.sort_unstable();
    assert_eq!(
        events,
        [WebhookEvent::JobCompleted, WebhookEvent::JobFailed]
    );
    assert_eq!(hooks.events_of(JobId::new()).await.unwrap(), []);
}

/// F521: what a step of a flow says may quote the page, a zero character
/// with it; the step ends all the same.
#[tokio::test]
async fn an_item_that_ends_with_a_zero_character_in_its_words_ends() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let parent = job(key.id, start, 1);
    let all = items(&parent, &["a.example"]);
    db.store.jobs().create(&parent, &all, start).await.unwrap();
    let held = common::hold(&db.store, parent.id, start).await;
    let mut end = all[0].clone();
    end.state = JobItemState::Failed;
    end.output = Some(serde_json::json!({ "error": "no a\0b" }));
    end.error = Some("no a\0b".to_owned());
    end.finished_at = Some(start);

    let repo = db.store.job_items();
    let after = repo
        .finish_all(held, std::slice::from_ref(&end), Some("no a\0b"))
        .await
        .unwrap();

    assert_eq!(after.items_failed, 1);
    assert_eq!(after.error.as_deref(), Some("no a\u{FFFD}b"));
    let kept = repo.list(parent.id, None, 1).await.unwrap().remove(0);
    assert_eq!(kept.error.as_deref(), Some("no a\u{FFFD}b"));
    assert_eq!(
        kept.output,
        Some(serde_json::json!({ "error": "no a\u{FFFD}b" }))
    );
}

/// F364: a job does not end without the event that reports it.
#[tokio::test]
async fn a_jobs_end_and_its_event_are_written_together_or_not_at_all() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let parent = job(key.id, start, 0);
    db.store.jobs().create(&parent, &[], start).await.unwrap();
    let origin = "https://hooks.example.org:443";
    let progress = delivery(&parent, WebhookEvent::JobProgress, origin, start);
    db.store.webhooks().enqueue(&progress).await.unwrap();
    let held = common::hold(&db.store, parent.id, start).await;
    let end = start + SignedDuration::from_secs(5);

    // An event that cannot be stored: its id is taken. The progress that
    // waits is not overtaken either.
    let refused = db
        .store
        .jobs()
        .finish_and_tell(held, JobState::Succeeded, None, end, |ended| {
            Some(WebhookDelivery {
                id: progress.id,
                ..delivery(ended, WebhookEvent::JobCompleted, origin, end)
            })
        })
        .await;
    assert!(refused.unwrap_err().is_conflict());
    let open = stored(&db.store, parent.id).await;
    assert_eq!((open.state, open.finished_at), (JobState::Running, None));
    let hooks = db.store.webhooks();
    let waits = hooks.get(progress.id).await.unwrap().unwrap();
    assert_eq!(waits.state, DeliveryState::Pending);
    assert_eq!(waits.event, WebhookEvent::JobProgress);

    // The same worker ends it later, with the event made of the ended job;
    // it overtakes the progress that still waits.
    let ended = db
        .store
        .jobs()
        .finish_and_tell(held, JobState::Partial, Some("expired"), end, |ended| {
            assert_eq!(ended.state, JobState::Partial);
            assert_eq!(ended.finished_at, Some(end));
            Some(delivery(ended, WebhookEvent::JobCompleted, origin, end))
        })
        .await
        .unwrap();
    assert_eq!(ended, stored(&db.store, parent.id).await);
    assert_eq!(count(&db.store, "webhook_deliveries").await, 2);
    let overtaken = hooks.get(progress.id).await.unwrap().unwrap();
    assert_eq!(overtaken.state, DeliveryState::Superseded);

    // An ended job is held by nobody: nothing more is reported of it.
    let again = db
        .store
        .jobs()
        .finish_and_tell(held, JobState::Failed, None, end, |ended| {
            Some(delivery(ended, WebhookEvent::JobFailed, origin, end))
        })
        .await;
    assert!(again.unwrap_err().is_lease_lost());
    assert_eq!(count(&db.store, "webhook_deliveries").await, 2);
}

#[tokio::test]
async fn a_progress_event_that_was_overtaken_is_not_delivered_late() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let parent = job(key.id, start, 0);
    let sibling = job(key.id, start, 0);
    db.store.jobs().create(&parent, &[], start).await.unwrap();
    db.store.jobs().create(&sibling, &[], start).await.unwrap();
    let hooks = db.store.webhooks();
    let origin = "https://hooks.example.org:443";
    let progress = |job: &Job, seconds| {
        delivery(
            job,
            WebhookEvent::JobProgress,
            origin,
            start + SignedDuration::from_secs(seconds),
        )
    };
    let ten = progress(&parent, 0);
    let twenty = progress(&parent, 10);
    let theirs = progress(&sibling, 5);
    hooks.enqueue(&ten).await.unwrap();
    hooks.enqueue(&theirs).await.unwrap();
    // One that is being attempted right now is not taken away.
    let in_flight = hooks
        .claim_due(start, start + SignedDuration::from_secs(30), &[])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(in_flight.id, ten.id);
    hooks.enqueue(&twenty).await.unwrap();
    assert_eq!(
        hooks.get(ten.id).await.unwrap().unwrap().state,
        DeliveryState::Pending
    );

    // The next one overtakes the one that only waits; another job's event
    // is untouched, and so is anything that is not progress.
    let thirty = progress(&parent, 20);
    hooks.enqueue(&thirty).await.unwrap();
    let overtaken = hooks.get(twenty.id).await.unwrap().unwrap();
    assert_eq!(overtaken.state, DeliveryState::Superseded);
    assert_eq!(overtaken.next_attempt_at, None);
    assert_eq!(overtaken.finished_at, Some(thirty.created_at));
    assert_eq!(
        hooks.get(theirs.id).await.unwrap().unwrap().state,
        DeliveryState::Pending
    );
    let end = delivery(
        &parent,
        WebhookEvent::JobCompleted,
        origin,
        start + SignedDuration::from_secs(40),
    );
    hooks.enqueue(&end).await.unwrap();
    // The end of the job overtakes the progress that still waits.
    assert_eq!(
        hooks.get(thirty.id).await.unwrap().unwrap().state,
        DeliveryState::Superseded
    );
    assert_eq!(
        hooks.get(end.id).await.unwrap().unwrap().state,
        DeliveryState::Pending
    );
}

/// A request of `key` with a result and one artifact row, accepted at `at`.
async fn fetched(
    store: &Store,
    key: ApiKeyId,
    job_id: Option<JobId>,
    at: Timestamp,
) -> kage_core::ids::RequestId {
    let mut request = common::request(Some(key));
    request.created_at = at;
    request.job_id = job_id;
    store.requests().insert(&request).await.unwrap();
    let record = FetchRecord {
        id: ResultId::new(),
        request_id: request.id,
        outcome: Outcome::Ok,
        status: Some(200),
        headers: Vec::new(),
        final_url: None,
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
        reading: None,
        created_at: at,
    };
    store.results().insert(&record).await.unwrap();
    sqlx::query(
        "INSERT INTO artifacts (id, content_hash, kind, content_type, size_bytes, stored_bytes,
                                encoding, request_id, created_at, expires_at)
         VALUES ($1, $2, $3, 'text/html', 1, 1, 'identity', $4, $5, $6)",
    )
    .bind(ArtifactId::new().as_uuid())
    .bind("a".repeat(64))
    .bind(ArtifactKind::DomHtml.as_str())
    .bind(request.id.as_uuid())
    .bind(at.to_sqlx())
    .bind((at + SignedDuration::from_hours(14 * 24)).to_sqlx())
    .execute(store.pool())
    .await
    .unwrap();
    request.id
}

async fn count(store: &Store, table: &str) -> i64 {
    // The table names are this file's own.
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(store.pool())
        .await
        .unwrap()
}

#[tokio::test]
async fn retention_and_the_purge_delete_a_keys_results_with_what_they_kept() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let other = common::api_key("other", &[Scope::Fetch]);
    db.store.api_keys().insert(&other).await.unwrap();
    let start = now();
    let old = start - SignedDuration::from_hours(20 * 24);

    // Fetches by themselves: an old and a new one of each key.
    let mine_old = fetched(&db.store, key.id, None, old).await;
    let mine_new = fetched(&db.store, key.id, None, start).await;
    let theirs_old = fetched(&db.store, other.id, None, old).await;
    // A job that ended long ago, one that ended just now, one that runs.
    let mut ended_old = job(key.id, old, 1);
    ended_old.state = JobState::Succeeded;
    ended_old.finished_at = Some(old + SignedDuration::from_hours(1));
    let mut ended_new = job(key.id, start, 1);
    ended_new.state = JobState::Succeeded;
    ended_new.finished_at = Some(start);
    let mut running = job(key.id, old, 1);
    running.state = JobState::Running;
    for one in [&ended_old, &ended_new, &running] {
        let its_items = items(one, &["a.example"]);
        db.store
            .jobs()
            .create(one, &its_items, one.created_at)
            .await
            .unwrap();
        fetched(&db.store, key.id, Some(one.id), one.created_at).await;
        db.store
            .webhooks()
            .enqueue(&delivery(
                one,
                WebhookEvent::JobCompleted,
                "https://hooks.example.org:443",
                one.created_at,
            ))
            .await
            .unwrap();
    }
    assert_eq!(count(&db.store, "requests").await, 6);
    assert_eq!(count(&db.store, "artifacts").await, 6);

    // The purge of one key before a moment: its own fetches, not the
    // other key's, and not what is part of a job.
    let cutoff = start - SignedDuration::from_hours(14 * 24);
    assert_eq!(
        db.store
            .requests()
            .delete_before(cutoff, Some(key.id))
            .await
            .unwrap(),
        (1, 1)
    );
    assert_eq!(db.store.requests().get(mine_old).await.unwrap(), None);
    assert!(db.store.requests().get(mine_new).await.unwrap().is_some());
    assert!(db.store.requests().get(theirs_old).await.unwrap().is_some());
    assert_eq!(
        db.store.results().get_by_request(mine_old).await.unwrap(),
        None
    );
    assert_eq!(count(&db.store, "requests").await, 5);
    assert_eq!(count(&db.store, "artifacts").await, 5);

    // Finished jobs before the moment go with everything of theirs; a job
    // that still runs stays, however old.
    let one_job = Deleted {
        jobs: 1,
        requests: 1,
        artifacts: 1,
    };
    assert_eq!(
        db.store.jobs().delete_finished(cutoff, None).await.unwrap(),
        one_job
    );
    assert_eq!(db.store.jobs().get(ended_old.id).await.unwrap(), None);
    assert!(db.store.jobs().get(ended_new.id).await.unwrap().is_some());
    assert!(db.store.jobs().get(running.id).await.unwrap().is_some());
    assert_eq!(count(&db.store, "job_items").await, 2);
    assert_eq!(count(&db.store, "requests").await, 4);
    assert_eq!(count(&db.store, "results").await, 4);
    assert_eq!(count(&db.store, "artifacts").await, 4);
    assert_eq!(count(&db.store, "webhook_deliveries").await, 2);

    // The retention of everything, for every key.
    assert_eq!(
        db.store
            .requests()
            .delete_before(cutoff, None)
            .await
            .unwrap(),
        (1, 1)
    );
    assert_eq!(db.store.requests().get(theirs_old).await.unwrap(), None);
    // A purge of everything a key has, to this moment.
    let everything = start + SignedDuration::from_secs(1);
    assert_eq!(
        db.store
            .jobs()
            .delete_finished(everything, Some(other.id))
            .await
            .unwrap(),
        Deleted::default()
    );
    assert_eq!(
        db.store
            .jobs()
            .delete_finished(everything, Some(key.id))
            .await
            .unwrap(),
        one_job
    );
    assert_eq!(
        db.store
            .requests()
            .delete_before(everything, Some(key.id))
            .await
            .unwrap(),
        (1, 1)
    );
    // What is left is the job that runs, and its request.
    assert_eq!(count(&db.store, "jobs").await, 1);
    assert_eq!(count(&db.store, "requests").await, 1);
    assert_eq!(count(&db.store, "artifacts").await, 1);

    // A purge leaves the results a running job has so far (F605), as it
    // leaves the request one of its items waits on, also one that is not the
    // job's yet, and one that has not ended: all are still somebody's work.
    let open = db
        .store
        .job_items()
        .open(running.id)
        .await
        .unwrap()
        .remove(0);
    let mut waited_on = common::request(Some(key.id));
    waited_on.created_at = old;
    db.store.requests().insert(&waited_on).await.unwrap();
    let held = common::hold(&db.store, running.id, start).await;
    assert!(
        db.store
            .job_items()
            .start(held, open.id, Some(waited_on.id), start)
            .await
            .unwrap()
    );
    let mut under_way = common::request(Some(key.id));
    under_way.created_at = start;
    db.store.requests().insert(&under_way).await.unwrap();
    assert_eq!(
        db.store
            .requests()
            .delete_before(everything, Some(key.id))
            .await
            .unwrap(),
        (0, 0)
    );
    assert!(db.store.jobs().get(running.id).await.unwrap().is_some());
    assert_eq!(count(&db.store, "results").await, 1);
    assert_eq!(count(&db.store, "artifacts").await, 1);
    for kept in [waited_on.id, under_way.id] {
        assert!(db.store.requests().get(kept).await.unwrap().is_some());
    }
    // A request that never ended is nobody's a day later; the one an item
    // waits on stays as long as the item is open.
    assert_eq!(
        db.store
            .requests()
            .delete_before(
                everything + SignedDuration::from_hours(2 * 24),
                Some(key.id)
            )
            .await
            .unwrap(),
        (1, 0)
    );
    assert_eq!(db.store.requests().get(under_way.id).await.unwrap(), None);
    assert!(
        db.store
            .requests()
            .get(waited_on.id)
            .await
            .unwrap()
            .is_some()
    );
    // An item may name a request that is not there (yet, or any more).
    let gone = kage_core::ids::RequestId::new();
    assert!(
        db.store
            .job_items()
            .start(held, open.id, Some(gone), start)
            .await
            .unwrap()
    );
    assert_eq!(
        db.store
            .job_items()
            .find_by_request(gone)
            .await
            .unwrap()
            .map(|item| item.id),
        Some(open.id)
    );
}

#[tokio::test]
async fn a_fetch_that_is_carried_on_as_a_job_becomes_part_of_it() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let request = common::request(Some(key.id));
    db.store.requests().insert(&request).await.unwrap();
    let mut carried = job(key.id, start, 1);
    carried.origin = JobOrigin::SyncOverflow;
    carried.state = JobState::Running;
    let mut item = items(&carried, &["example.org"]).remove(0);
    item.state = JobItemState::Running;
    item.request_id = Some(request.id);
    item.started_at = Some(start);
    db.store
        .jobs()
        .create(&carried, &[item.clone()], start)
        .await
        .unwrap();

    assert!(
        db.store
            .requests()
            .adopt(request.id, carried.id)
            .await
            .unwrap()
    );

    let adopted = db.store.requests().get(request.id).await.unwrap().unwrap();
    assert_eq!(adopted.job_id, Some(carried.id));
    assert_eq!(
        stored(&db.store, carried.id).await.origin,
        JobOrigin::SyncOverflow
    );
    assert_eq!(db.store.job_items().open(carried.id).await.unwrap(), [item]);
    assert!(
        !db.store
            .requests()
            .adopt(kage_core::ids::RequestId::new(), carried.id)
            .await
            .unwrap()
    );
}

/// L2 and the owner's decision on QA round four's api-05: the jobs a key
/// asked for and the fetches carried on as jobs are counted apart. A
/// carried fetch is neither one of `open_of_key`'s jobs nor its waiting
/// items, however its item waits; `open_carried_of_key` counts it while it
/// is queued, running or paused, and no more once it ended, nor another
/// key's.
#[tokio::test]
async fn a_keys_carried_fetches_are_counted_apart_from_its_jobs() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let other = common::seed_key(&db.store).await;
    let jobs = db.store.jobs();
    let start = now();

    let asked = job(key.id, start, 2);
    jobs.create(&asked, &items(&asked, &["a.example", "b.example"]), start)
        .await
        .unwrap();
    let mut carried = Vec::new();
    for state in [
        JobState::Queued,
        JobState::Running,
        JobState::Paused,
        JobState::Succeeded,
    ] {
        let mut one = job(key.id, start, 1);
        one.origin = JobOrigin::SyncOverflow;
        one.state = state;
        // A carried fetch whose item still waits is no waiting item either.
        jobs.create(&one, &items(&one, &["c.example"]), start)
            .await
            .unwrap();
        carried.push(one);
    }
    let mut theirs = job(other.id, start, 1);
    theirs.origin = JobOrigin::SyncOverflow;
    jobs.create(&theirs, &items(&theirs, &["d.example"]), start)
        .await
        .unwrap();

    let open = jobs.open_of_key(key.id, 100).await.unwrap();
    assert_eq!((open.jobs, open.queued_items), (1, 2));
    assert_eq!(jobs.open_carried_of_key(key.id).await.unwrap(), 3);
    assert_eq!(jobs.open_carried_of_key(other.id).await.unwrap(), 1);
    assert_eq!(jobs.open_carried_of_key(ApiKeyId::new()).await.unwrap(), 0);
}

/// F250: `open_carried_of_key` runs on every fetch the cache does not hold.
/// For a key with many retained jobs it reads the partial index of the
/// carried fetches under way, not every job of the key. The query is taken
/// from the committed `.sqlx/` data, so the check follows the query's own
/// text: an index whose predicate the query does not imply is never chosen.
#[tokio::test]
async fn counting_a_keys_carried_fetches_reads_their_partial_index() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let other = common::seed_key(&db.store).await;
    let jobs = db.store.jobs();
    let start = now();

    // Two thousand jobs the key had, kept until the retention deletes them;
    // two hundred jobs it asked for that are open; three hundred carried
    // fetches of another key under way; and one of its own. Every other
    // index that could serve the query (the key's jobs, the open jobs)
    // holds hundreds of rows for it.
    let seed = "INSERT INTO jobs (id, api_key_id, kind, state, origin, spec, created_at, finished_at) \
                SELECT gen_random_uuid(), $1, 'batch', $2, $3, '{}'::jsonb, now(), \
                       CASE WHEN $2 = 'succeeded' THEN now() END \
                FROM generate_series(1, $4)";
    for (owner, state, origin, rows) in [
        (key.id, "succeeded", "api", 1000),
        (key.id, "succeeded", "sync_overflow", 1000),
        (key.id, "queued", "api", 200),
        (other.id, "running", "sync_overflow", 300),
    ] {
        sqlx::query(seed)
            .bind(owner.as_uuid())
            .bind(state)
            .bind(origin)
            .bind(rows)
            .execute(db.store.pool())
            .await
            .unwrap();
    }
    let mut open = job(key.id, start, 1);
    open.origin = JobOrigin::SyncOverflow;
    jobs.create(&open, &items(&open, &["c.example"]), start)
        .await
        .unwrap();
    sqlx::query("ANALYZE jobs")
        .execute(db.store.pool())
        .await
        .unwrap();
    assert_eq!(jobs.open_carried_of_key(key.id).await.unwrap(), 1);

    // A sequential scan is ruled out, which the estimates of a table this
    // small could favour. The other indexes stay eligible: the plan shows
    // that the query's predicate implies the index's and that the index
    // is the cheapest way in (review of #109).
    let query = committed_query(r#"AS "carried!""#);
    let mut tx = db.store.pool().begin().await.unwrap();
    sqlx::query("SET LOCAL enable_seqscan = off")
        .execute(&mut *tx)
        .await
        .unwrap();
    let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN {query}")))
        .bind(key.id.as_uuid())
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    let plan = plan.join("\n");
    assert!(plan.contains("jobs_key_open_carried_idx"), "{plan}");
}

/// The text of the one query in the committed `.sqlx/` data that contains
/// `marker`.
fn committed_query(marker: &str) -> String {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.sqlx");
    let found: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .filter_map(|text| {
            let data: serde_json::Value = serde_json::from_str(&text).unwrap();
            data["query"].as_str().map(str::to_owned)
        })
        .filter(|query| query.contains(marker))
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    found.into_iter().next().unwrap()
}

/// A page of a crawl at a position, waiting, for the fencing tests.
fn waiting_page(job: JobId, seq: u64, at: Timestamp) -> FrontierEntry {
    let url = format!("https://example.org/{seq}");
    FrontierEntry {
        id: FrontierId::new(),
        job_id: job,
        seq,
        url: url.clone(),
        url_key: url,
        site: "example.org".to_owned(),
        depth: 0,
        state: FrontierState::Queued,
        skip_reason: None,
        source: FrontierSource::Seed,
        found_on: None,
        discovered_from: None,
        furniture: false,
        links: Vec::new(),
        text_links: 0,
        spellings: Vec::new(),
        final_url: None,
        left_site: false,
        content_hash: None,
        simhash: None,
        duplicate_of: None,
        near_duplicate_of: None,
        lastmod: None,
        item_id: None,
        created_at: at,
        fetched_at: None,
    }
}

/// F249: the lease is the fencing token. A worker whose lease ran out and
/// was taken by another claim writes nothing of the job any more, whatever
/// it writes: every write it makes under its old lease is refused as
/// `LeaseLost` and changes nothing, and the new holder's go through.
#[tokio::test]
async fn a_worker_whose_lease_was_taken_over_writes_nothing_of_the_job() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let (jobs, items, frontier) = (
        db.store.jobs(),
        db.store.job_items(),
        db.store.crawl_frontier(),
    );
    let parent = job(key.id, start, 2);
    let all = items_of(&parent);
    jobs.create(&parent, &all, start).await.unwrap();
    let mine = waiting_page(parent.id, 0, start);

    // A claims it, starts an item and writes the frontier; its lease runs
    // out without a renewal, and B claims the job: no clock is waited for.
    let (alice, bob) = (Uuid::now_v7(), Uuid::now_v7());
    let lease = start + SignedDuration::from_secs(60);
    assert_eq!(
        jobs.claim(alice, start, lease, 1, &[]).await.unwrap().len(),
        1
    );
    let old = Lease::new(parent.id, alice);
    assert!(items.start(old, all[0].id, None, start).await.unwrap());
    frontier
        .save(old, std::slice::from_ref(&mine))
        .await
        .unwrap();
    let after = lease + SignedDuration::from_secs(1);
    let taken = jobs
        .claim(bob, after, after + SignedDuration::from_secs(60), 1, &[])
        .await
        .unwrap();
    assert_eq!(taken.len(), 1);
    let new = Lease::new(parent.id, bob);
    let job_before = stored(&db.store, parent.id).await;
    let items_before = items.list(parent.id, None, 10).await.unwrap();
    let frontier_before = frontier.all(parent.id).await.unwrap();

    // Everything A writes of the job is refused.
    let lost = |error: StoreError| {
        assert!(error.is_lease_lost(), "{error}");
        assert!(!error.is_connection());
    };
    assert_eq!(
        jobs.renew(old, after + SignedDuration::from_hours(1), PATIENCE)
            .await
            .unwrap(),
        None
    );
    lost(jobs.release(old, None).await.unwrap_err());
    lost(
        jobs.release(old, Some((after + SignedDuration::from_hours(1), "error")))
            .await
            .unwrap_err(),
    );
    lost(jobs.set_paused(old, None).await.unwrap_err());
    lost(
        jobs.finish(old, JobState::Succeeded, None, after)
            .await
            .unwrap_err(),
    );
    lost(
        jobs.set_visitors(old, &serde_json::json!({ "a.example": [] }))
            .await
            .unwrap_err(),
    );
    lost(
        jobs.set_crawl(old, &serde_json::json!({ "begun": 9 }))
            .await
            .unwrap_err(),
    );
    let mut grown = all[0].clone();
    grown.id = JobItemId::new();
    lost(items.append(old, &grown).await.unwrap_err());
    lost(items.start(old, all[1].id, None, after).await.unwrap_err());
    lost(items.defer(old, all[0].id, None, None).await.unwrap_err());
    let mut done = items_before[0].clone();
    done.state = JobItemState::Succeeded;
    done.outcome = Some(Outcome::Ok);
    done.finished_at = Some(after);
    lost(items.finish(old, &done).await.unwrap_err());
    lost(
        items
            .end_queued(
                old,
                JobItemState::Cancelled,
                Some("cancelled"),
                &HashMap::new(),
                after,
            )
            .await
            .unwrap_err(),
    );
    let mut read = mine.clone();
    read.state = FrontierState::Done;
    lost(frontier.save(old, &[read.clone()]).await.unwrap_err());
    lost(frontier.claim(old, 0, all[0].id).await.unwrap_err());
    // ...and nothing of it changed.
    assert_eq!(stored(&db.store, parent.id).await, job_before);
    assert_eq!(items.list(parent.id, None, 10).await.unwrap(), items_before);
    assert_eq!(frontier.all(parent.id).await.unwrap(), frontier_before);
    assert_eq!(
        jobs.visitors(parent.id).await.unwrap(),
        serde_json::json!({})
    );
    assert_eq!(
        jobs.crawl(parent.id).await.unwrap(),
        serde_json::Value::Null
    );

    // B's writes go through.
    assert!(
        jobs.renew(new, after + SignedDuration::from_hours(1), PATIENCE)
            .await
            .unwrap()
            .is_some()
    );
    assert!(items.defer(new, all[0].id, None, None).await.unwrap());
    frontier.save(new, &[read]).await.unwrap();
    jobs.set_crawl(new, &serde_json::json!({ "begun": 1 }))
        .await
        .unwrap();
    assert_eq!(items.finish(new, &done).await.unwrap().items_succeeded, 1);
    let ended = jobs
        .finish(new, JobState::Succeeded, None, after)
        .await
        .unwrap();
    assert_eq!(ended.state, JobState::Succeeded);
    // An ended job is held by nobody.
    assert_eq!(
        jobs.renew(new, after + SignedDuration::from_hours(1), PATIENCE)
            .await
            .unwrap(),
        None
    );
}

/// F249: a write under way when the lease changes hands is refused too.
/// A's write waits for the row a claim of B's has locked and not yet
/// committed; once B commits, A's write finds the job is not held under
/// its lease any more, and writes nothing. The fencing is in the
/// statement, not in a look before it: the writes that lock the job's row
/// first (an item's end, the job's end, the crawl) and those that check
/// the lease in the statement that writes (an item begun, given back or
/// added, a page of the frontier claimed; review of #113).
#[tokio::test]
async fn a_write_under_way_when_the_lease_changes_hands_writes_nothing() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let parent = job(key.id, start, 2);
    let all = items_of(&parent);
    db.store.jobs().create(&parent, &all, start).await.unwrap();
    let old = common::hold(&db.store, parent.id, start).await;
    assert!(
        db.store
            .job_items()
            .start(old, all[0].id, None, start)
            .await
            .unwrap()
    );
    db.store
        .crawl_frontier()
        .save(old, &[waiting_page(parent.id, 0, start)])
        .await
        .unwrap();
    let items_before = db
        .store
        .job_items()
        .list(parent.id, None, 10)
        .await
        .unwrap();
    let frontier_before = db.store.crawl_frontier().all(parent.id).await.unwrap();
    let bob = Uuid::now_v7();

    for write in [
        "finish an item",
        "end the job",
        "write the crawl",
        "begin an item",
        "give an item back",
        "add an item",
        "claim a page",
    ] {
        // B's claim, under way: the row is locked until it commits.
        let mut claim = db.store.pool().begin().await.unwrap();
        sqlx::query("UPDATE jobs SET worker = $2 WHERE id = $1")
            .bind(parent.id.as_uuid())
            .bind(bob)
            .execute(&mut *claim)
            .await
            .unwrap();
        let store = db.store.clone();
        let (running, queued) = (all[0].clone(), all[1].clone());
        let writing = tokio::spawn(async move {
            let items = store.job_items();
            match write {
                "finish an item" => {
                    let mut done = running;
                    done.state = JobItemState::Succeeded;
                    done.finished_at = Some(start);
                    items.finish(old, &done).await.map(|_| ())
                }
                "end the job" => store
                    .jobs()
                    .finish(old, JobState::Succeeded, None, start)
                    .await
                    .map(|_| ()),
                "write the crawl" => {
                    store
                        .jobs()
                        .set_crawl(old, &serde_json::json!({ "late": true }))
                        .await
                }
                "begin an item" => items.start(old, queued.id, None, start).await.map(|_| ()),
                "give an item back" => items.defer(old, running.id, None, None).await.map(|_| ()),
                "add an item" => {
                    let mut grown = queued;
                    grown.id = JobItemId::new();
                    items.append(old, &grown).await.map(|_| ())
                }
                _ => store
                    .crawl_frontier()
                    .claim(old, 0, running.id)
                    .await
                    .map(|_| ()),
            }
        });
        // A's write waits for B's lock: it began before B committed. Only
        // this database's waits on the jobs table count: another test's
        // are not A's.
        loop {
            let blocked: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity
                 WHERE datname = current_database() AND pid <> pg_backend_pid()
                   AND wait_event_type = 'Lock' AND query ILIKE '%jobs%'",
            )
            .fetch_one(db.store.pool())
            .await
            .unwrap();
            if blocked > 0 {
                break;
            }
            assert!(!writing.is_finished(), "{write} did not wait for the claim");
            tokio::task::yield_now().await;
        }
        claim.commit().await.unwrap();
        let refused = writing.await.unwrap().unwrap_err();
        assert!(refused.is_lease_lost(), "{write}: {refused}");
        let job = stored(&db.store, parent.id).await;
        assert_eq!(job.finished_at, None, "{write}");
        assert_eq!(job.items_succeeded, 0, "{write}");
        assert_eq!(
            db.store.jobs().crawl(parent.id).await.unwrap(),
            serde_json::Value::Null
        );
        assert_eq!(
            db.store
                .job_items()
                .list(parent.id, None, 10)
                .await
                .unwrap(),
            items_before,
            "{write}"
        );
        assert_eq!(
            db.store.crawl_frontier().all(parent.id).await.unwrap(),
            frontier_before,
            "{write}"
        );
        // A holds it again for the next round.
        sqlx::query("UPDATE jobs SET worker = $2 WHERE id = $1")
            .bind(parent.id.as_uuid())
            .bind(old.token)
            .execute(db.store.pool())
            .await
            .unwrap();
    }
    let open = db.store.job_items().open(parent.id).await.unwrap();
    assert_eq!(open.len(), 2);
}

/// Review of #113 (F249): the result that says what ended a request the
/// site never answered (an item that ended before its attempt, F109) is
/// written only under the job's lease. A worker that lost the job ends
/// none of its requests, and the holder's own end of the request is not
/// taken from it.
#[tokio::test]
async fn a_worker_whose_lease_was_taken_over_ends_none_of_the_jobs_requests() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let parent = job(key.id, start, 2);
    db.store
        .jobs()
        .create(&parent, &items_of(&parent), start)
        .await
        .unwrap();
    let old = common::hold(&db.store, parent.id, start).await;
    let mut request = common::request(Some(key.id));
    request.job_id = Some(parent.id);
    db.store.requests().insert(&request).await.unwrap();
    let new = common::hold(&db.store, parent.id, start).await;
    // F497: nor does it begin one, which the holder would know nothing of.
    let mut late = common::request(Some(key.id));
    late.job_id = Some(parent.id);
    let requests = db.store.requests();
    let refused = requests.insert_under(&late, old).await.unwrap_err();
    assert!(refused.is_lease_lost(), "{refused}");
    assert_eq!(requests.get(late.id).await.unwrap(), None);
    requests.insert_under(&late, new).await.unwrap();
    assert_eq!(requests.get(late.id).await.unwrap(), Some(late));
    let ended = FetchRecord {
        id: ResultId::new(),
        request_id: request.id,
        outcome: Outcome::ProviderError,
        status: None,
        headers: Vec::new(),
        final_url: None,
        redirects: Vec::new(),
        truncated: false,
        extract: None,
        xhr: None,
        artifacts: Vec::new(),
        persona: None,
        block: None,
        cached: false,
        cached_at: None,
        reason: Some("cancelled".to_owned()),
        visit: Visit::default(),
        reading: None,
        created_at: start,
    };

    let refused = db
        .store
        .results()
        .insert_under(&ended, old)
        .await
        .unwrap_err();
    assert!(refused.is_lease_lost(), "{refused}");
    assert!(
        db.store
            .results()
            .get_by_request(request.id)
            .await
            .unwrap()
            .is_none()
    );
    let open = db.store.requests().get(request.id).await.unwrap().unwrap();
    assert_eq!((open.outcome, open.finished_at), (None, None));

    db.store.results().insert_under(&ended, new).await.unwrap();
    assert_eq!(
        db.store
            .results()
            .get_by_request(request.id)
            .await
            .unwrap()
            .map(|record| record.id),
        Some(ended.id)
    );
    let closed = db.store.requests().get(request.id).await.unwrap().unwrap();
    assert_eq!(closed.outcome, Some(Outcome::ProviderError));
    // Twice is a conflict, as for any result.
    let again = db
        .store
        .results()
        .insert_under(
            &FetchRecord {
                id: ResultId::new(),
                ..ended.clone()
            },
            new,
        )
        .await
        .unwrap_err();
    assert!(again.is_record_conflict(), "{again}");

    // A request of another job is not the lease's to end (review of #113).
    let elsewhere = job(key.id, start, 1);
    db.store
        .jobs()
        .create(&elsewhere, &items_of(&elsewhere), start)
        .await
        .unwrap();
    let mut theirs = common::request(Some(key.id));
    theirs.job_id = Some(elsewhere.id);
    db.store.requests().insert(&theirs).await.unwrap();
    let refused = db
        .store
        .results()
        .insert_under(
            &FetchRecord {
                id: ResultId::new(),
                request_id: theirs.id,
                ..ended.clone()
            },
            new,
        )
        .await
        .unwrap_err();
    // Not the lease's loss: the job is still the writer's (review of #113).
    assert!(
        matches!(refused, StoreError::OtherJob { request, job } if request == theirs.id && job == parent.id),
        "{refused:?}"
    );
    assert!(
        db.store
            .results()
            .get_by_request(theirs.id)
            .await
            .unwrap()
            .is_none()
    );
    let open = db.store.requests().get(theirs.id).await.unwrap().unwrap();
    assert_eq!((open.outcome, open.finished_at), (None, None));

    // A request of no job (a carried fetch's, written after its job) is
    // ended under the lease and made the job's.
    let orphan = common::request(Some(key.id));
    db.store.requests().insert(&orphan).await.unwrap();
    db.store
        .results()
        .insert_under(
            &FetchRecord {
                id: ResultId::new(),
                request_id: orphan.id,
                ..ended.clone()
            },
            new,
        )
        .await
        .unwrap();
    let adopted = db.store.requests().get(orphan.id).await.unwrap().unwrap();
    assert_eq!(adopted.job_id, Some(parent.id));
    assert_eq!(adopted.outcome, Some(Outcome::ProviderError));

    // Nor is a request of no job but of another key (review of #113's
    // fourth round).
    let other = common::api_key("other", &[Scope::Fetch]);
    db.store.api_keys().insert(&other).await.unwrap();
    let stranger = common::request(Some(other.id));
    db.store.requests().insert(&stranger).await.unwrap();
    let refused = db
        .store
        .results()
        .insert_under(
            &FetchRecord {
                id: ResultId::new(),
                request_id: stranger.id,
                ..ended
            },
            new,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(refused, StoreError::OtherJob { .. }),
        "{refused:?}"
    );
    let kept = db.store.requests().get(stranger.id).await.unwrap().unwrap();
    assert_eq!((kept.job_id, kept.outcome), (None, None));
}

/// F388: a flow is let act only by whoever holds its job, once, and only
/// that worker takes the mark back.
#[tokio::test]
async fn a_flow_is_marked_as_acting_once_and_under_the_lease_of_its_job() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let parent = job(key.id, start, 1);
    let jobs = db.store.jobs();
    jobs.create(&parent, &items_of(&parent), start)
        .await
        .unwrap();
    let old = Some(common::hold(&db.store, parent.id, start).await);
    let new = Some(common::hold(&db.store, parent.id, start).await);
    let requests = db.store.requests();
    let mut request = common::request(Some(key.id));
    request.job_id = Some(parent.id);
    requests.insert(&request).await.unwrap();
    let alone = common::request(Some(key.id));
    requests.insert(&alone).await.unwrap();

    // One whose job was taken over may not let it act.
    let refused = requests.mark_acted(request.id, old, start).await;
    assert!(refused.unwrap_err().is_lease_lost());
    assert!(requests.acted_at(request.id).await.unwrap().is_none());
    // Nor does the lease of a job speak for a request that is not the job's.
    assert!(!requests.mark_acted(alone.id, new, start).await.unwrap());
    assert!(!requests.mark_acted(request.id, None, start).await.unwrap());

    assert!(requests.mark_acted(request.id, new, start).await.unwrap());
    assert!(requests.acted_at(request.id).await.unwrap().is_some());
    // Marked before: a second run is not let act.
    assert!(!requests.mark_acted(request.id, new, start).await.unwrap());

    let refused = requests.unmark_acted(request.id, old, start).await;
    assert!(refused.unwrap_err().is_lease_lost());
    assert!(requests.acted_at(request.id).await.unwrap().is_some());
    // The mark of another run stays.
    let other = start + SignedDuration::from_millis(1);
    requests.unmark_acted(request.id, new, other).await.unwrap();
    assert!(requests.acted_at(request.id).await.unwrap().is_some());
    requests.unmark_acted(request.id, new, start).await.unwrap();
    assert!(requests.acted_at(request.id).await.unwrap().is_none());
    assert!(requests.mark_acted(request.id, new, start).await.unwrap());

    // The request of no job needs no lease; one that has ended acts no more.
    assert!(requests.mark_acted(alone.id, None, start).await.unwrap());
    requests.unmark_acted(alone.id, None, start).await.unwrap();
    sqlx::query("UPDATE requests SET outcome = 'ok', finished_at = $2 WHERE id = $1")
        .bind(alone.id.as_uuid())
        .bind(start.to_sqlx())
        .execute(db.store.pool())
        .await
        .unwrap();
    assert!(!requests.mark_acted(alone.id, None, start).await.unwrap());
    // One nobody knows of has not acted.
    assert!(
        requests
            .acted_at(kage_core::ids::RequestId::new())
            .await
            .unwrap()
            .is_none()
    );
}

/// F628: a `POST` is marked by whoever knows its last mark, and by nobody once
/// it has ended. No lease is asked for: a fetch that was carried on as a job
/// goes on without one, while its request is the job's by then.
#[tokio::test]
async fn a_post_is_marked_as_sent_by_one_worker_at_a_time() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let parent = job(key.id, start, 1);
    db.store
        .jobs()
        .create(&parent, &items_of(&parent), start)
        .await
        .unwrap();
    let requests = db.store.requests();
    let alone = common::request(Some(key.id));
    let mut of_a_job = common::request(Some(key.id));
    of_a_job.job_id = Some(parent.id);
    let later = start + SignedDuration::from_secs(1);
    let held_off = |marked: Result<(), StoreError>| {
        let refused = marked.unwrap_err();
        assert!(refused.is_record_conflict(), "{refused}");
        assert!(!refused.is_connection(), "{refused}");
    };
    for request in [alone, of_a_job] {
        let id = request.id;
        held_off(requests.mark_sent(id, None, start).await);
        requests.insert(&request).await.unwrap();
        requests.mark_sent(id, None, start).await.unwrap();
        assert_eq!(requests.acted_at(id).await.unwrap(), Some(start));
        // Of two that knew of no mark the second one sends nothing.
        held_off(requests.mark_sent(id, None, later).await);
        assert_eq!(requests.acted_at(id).await.unwrap(), Some(start));
        // Whoever knows of the first may send the next.
        requests.mark_sent(id, Some(start), later).await.unwrap();
        held_off(requests.mark_sent(id, Some(start), later).await);
        assert_eq!(requests.acted_at(id).await.unwrap(), Some(later));

        sqlx::query("UPDATE requests SET outcome = 'ok', finished_at = $2 WHERE id = $1")
            .bind(id.as_uuid())
            .bind(later.to_sqlx())
            .execute(db.store.pool())
            .await
            .unwrap();
        held_off(requests.mark_sent(id, Some(later), later).await);
    }
}

/// Review of #113's third round: a job created under its lease (a fetch
/// carried on as a job) makes the requests its items name its own in the
/// same transaction; one not written yet (its begin outlasted the wall
/// time) does not keep the job from being created. A request of another
/// key is never made the job's, there or by `adopt` (review of #113's
/// fourth round).
#[tokio::test]
async fn a_job_created_under_its_lease_makes_its_written_requests_its_own() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let other = common::api_key("other", &[Scope::Fetch]);
    db.store.api_keys().insert(&other).await.unwrap();
    let start = now();
    let carried = job(key.id, start, 3);
    let written = common::request(Some(key.id));
    db.store.requests().insert(&written).await.unwrap();
    let theirs = common::request(Some(other.id));
    db.store.requests().insert(&theirs).await.unwrap();
    let unwritten = kage_core::ids::RequestId::new();
    let mut items = items(&carried, &["a.example", "b.example", "c.example"]);
    items[0].request_id = Some(written.id);
    items[1].request_id = Some(unwritten);
    items[2].request_id = Some(theirs.id);
    let created = db
        .store
        .jobs()
        .create_leased(
            &carried,
            &items,
            start,
            Uuid::now_v7(),
            start + SignedDuration::from_mins(1),
        )
        .await
        .unwrap();
    assert!(matches!(created, Created::New), "{created:?}");
    let adopted = db.store.requests().get(written.id).await.unwrap().unwrap();
    assert_eq!(adopted.job_id, Some(carried.id));
    assert!(db.store.requests().get(unwritten).await.unwrap().is_none());
    let kept = db.store.requests().get(theirs.id).await.unwrap().unwrap();
    assert_eq!(kept.job_id, None);
    assert!(
        !db.store
            .requests()
            .adopt(theirs.id, carried.id)
            .await
            .unwrap()
    );
    let kept = db.store.requests().get(theirs.id).await.unwrap().unwrap();
    assert_eq!(kept.job_id, None);
    // Nor is a request of another job, by `adopt`.
    let elsewhere = job(key.id, start, 0);
    db.store
        .jobs()
        .create(&elsewhere, &[], start)
        .await
        .unwrap();
    assert!(
        !db.store
            .requests()
            .adopt(written.id, elsewhere.id)
            .await
            .unwrap()
    );
    let kept = db.store.requests().get(written.id).await.unwrap().unwrap();
    assert_eq!(kept.job_id, Some(carried.id));
}

/// What a crawl shows before its worker begins is stored with it, and not
/// where another job has its idempotency key.
#[tokio::test]
async fn what_a_crawl_shows_before_its_worker_begins_is_stored_with_it() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let jobs = db.store.jobs();
    let mut crawl = job(key.id, start, 0);
    crawl.idempotency_key = Some("once".to_owned());
    let first = serde_json::json!({ "progress": { "max_pages": 5 } });
    let made = jobs.create_crawl(&crawl, &[], start, &first).await;
    assert!(matches!(made.unwrap(), Created::New));
    assert_eq!(jobs.crawl(crawl.id).await.unwrap(), first);
    let mut again = job(key.id, start, 0);
    again.idempotency_key = Some("once".to_owned());
    let second = serde_json::json!({ "progress": { "max_pages": 7 } });
    let made = jobs.create_crawl(&again, &[], start, &second).await;
    assert!(matches!(made.unwrap(), Created::Existing(existing) if existing.id == crawl.id));
    assert_eq!(jobs.crawl(crawl.id).await.unwrap(), first);
}

fn items_of(job: &Job) -> Vec<JobItem> {
    items(job, &["a.example", "b.example"])
}

/// F40: a key's jobs come newest first and page by page, by their moment
/// and then their id; another key's are in the operator's list alone.
#[tokio::test]
async fn jobs_are_listed_newest_first_by_key_and_for_the_operator() {
    let db = TestDb::migrated().await;
    let jobs = db.store.jobs();
    let mine = common::seed_key(&db.store).await;
    let theirs = common::api_key("another", &[Scope::Jobs]);
    db.store.api_keys().insert(&theirs).await.unwrap();
    let start = now();
    let mut all = Vec::new();
    for (key, minutes) in [(&mine, 0), (&theirs, 1), (&mine, 2), (&mine, 2), (&mine, 1)] {
        let job = job(key.id, start + SignedDuration::from_mins(minutes), 0);
        jobs.insert(&job).await.unwrap();
        all.push(job);
    }
    all.sort_by_key(|job| std::cmp::Reverse((job.created_at, job.id)));
    let own: Vec<Job> = all
        .iter()
        .filter(|job| job.api_key_id == mine.id)
        .cloned()
        .collect();

    assert_eq!(jobs.list_of_all_keys(None, 10).await.unwrap(), all);
    assert_eq!(jobs.list_of_key(mine.id, None, 10).await.unwrap(), own);
    let mut paged = Vec::new();
    let mut before = None;
    loop {
        let page = jobs.list_of_key(mine.id, before, 1).await.unwrap();
        let Some(last) = page.last() else { break };
        // A place survives being written down.
        before = Some(JobCursor::of(last).to_string().parse().unwrap());
        paged.extend(page);
    }
    assert_eq!(paged, own);
    let after_first = Some(JobCursor::of(&all[0]));
    assert_eq!(
        jobs.list_of_all_keys(after_first, 10).await.unwrap(),
        all[1..]
    );
    for text in [
        "",
        "1",
        "x_y",
        "-1_0199c1f2-6b7a-7c3e-9d41-2f8a5b6c7d8e",
        "1_2",
    ] {
        assert!(text.parse::<JobCursor>().is_err(), "{text:?}");
    }

    let kept = serde_json::json!({ "progress": { "max_pages": 5 } });
    sqlx::query("UPDATE jobs SET crawl = $2 WHERE id = $1")
        .bind(own[0].id.as_uuid())
        .bind(&kept)
        .execute(db.store.pool())
        .await
        .unwrap();
    let crawls = jobs.crawls(&[own[0].id, own[1].id]).await.unwrap();
    assert_eq!(crawls, [(own[0].id, kept)].into());
}

/// F40: a page of a key's jobs is read from `jobs_key_created_idx`, from
/// the cursor on: neither the key's other jobs nor another key's are read
/// for it, so that the list needs no index of its own. The query is the
/// committed one, as in the test of the carried fetches above.
#[tokio::test]
async fn a_page_of_a_keys_jobs_is_read_from_the_index_of_the_key() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let other = common::seed_key(&db.store).await;
    for owner in [&key, &other] {
        sqlx::query(
            "INSERT INTO jobs (id, api_key_id, kind, spec, created_at) \
             SELECT gen_random_uuid(), $1, 'batch', '{}'::jsonb, \
                    now() - make_interval(secs => second) \
             FROM generate_series(1, 3000) AS second",
        )
        .bind(owner.id.as_uuid())
        .execute(db.store.pool())
        .await
        .unwrap();
    }
    sqlx::query("ANALYZE jobs")
        .execute(db.store.pool())
        .await
        .unwrap();
    // The place 2000 jobs down the list.
    let newest = db.store.jobs().list_of_key(key.id, None, 1).await.unwrap();
    let before = newest[0].created_at - SignedDuration::from_secs(1999);

    let query = committed_query("WHERE api_key_id = $1\n               AND (created_at, id) <");
    let plan: serde_json::Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (ANALYZE, FORMAT JSON) {query}"
    )))
    .bind(key.id.as_uuid())
    .bind(before.to_sqlx())
    .bind(Uuid::max())
    .bind(51_i64)
    .fetch_one(db.store.pool())
    .await
    .unwrap();
    let mut node = &plan[0]["Plan"];
    while let Some(below) = node["Plans"].get(0) {
        node = below;
    }
    assert_eq!(node["Index Name"], "jobs_key_created_idx", "{plan}");
    let bounds = node["Index Cond"].as_str().unwrap();
    assert!(
        bounds.contains("api_key_id") && bounds.contains("created_at"),
        "{plan}"
    );
    let read = node["Actual Rows"].as_f64().unwrap();
    assert!(
        read < 100.0,
        "{read} rows were read for a page of 50: {plan}"
    );
}

/// What `JobRepo::waiting_on_sites` asked before F316: it read every waiting
/// item of the key. Kept as the reference its counts are held against.
const WAITING_BEFORE_F316: &str = "SELECT i.site, \
    (count(*) FILTER (WHERE j.kind <> 'flow') \
     + count(DISTINCT j.id) FILTER (WHERE j.kind = 'flow'))::bigint \
    FROM jobs j JOIN job_items i ON i.job_id = j.id \
    WHERE j.api_key_id = $1 AND j.state IN ('queued', 'running', 'paused') \
      AND i.state IN ('queued', 'running') AND i.site = ANY($2) \
      AND ($3::text IS NULL OR j.spec ->> 'session_id' = $3) \
    GROUP BY i.site";

/// F316: what waits of a key on the sites of a request: the items that have
/// not ended of its open jobs, a flow once however many steps are left. The
/// query before F316 counts the same.
#[tokio::test]
async fn what_waits_on_a_site_is_the_keys_open_items_there_and_a_flow_once() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let other = common::seed_key(&db.store).await;
    let idle = common::seed_key(&db.store).await;
    let start = now();
    let (a, b, c) = ("a.example", "b.example", "c.example");
    let of = |owner: ApiKeyId, kind: JobKind, state: JobState, session: Option<&str>| Job {
        kind,
        state,
        finished_at: (state == JobState::Failed).then_some(start),
        spec: serde_json::json!({ "session_id": session }),
        ..job(owner, start, 0)
    };
    let batch = of(key.id, JobKind::Batch, JobState::Queued, None);
    let flow = of(key.id, JobKind::Flow, JobState::Running, None);
    let second = of(key.id, JobKind::Flow, JobState::Queued, None);
    let crawl = of(key.id, JobKind::Crawl, JobState::Running, None);
    let paused = of(key.id, JobKind::Batch, JobState::Paused, Some("order-17"));
    let over = of(key.id, JobKind::Batch, JobState::Failed, None);
    let theirs = of(other.id, JobKind::Batch, JobState::Queued, None);
    for (job, sites) in [
        (&batch, &[a, a, a, a, a, b][..]),
        (&flow, &[a, a, b]),
        (&second, &[a, a]),
        (&crawl, &[b, b, b]),
        (&paused, &[a, c]),
        (&over, &[a]),
        (&theirs, &[a, a]),
    ] {
        let mut all = items(job, sites);
        if job.id == flow.id {
            // A step of no site is no page of any.
            all[1].site = None;
        }
        if job.id == batch.id {
            // One under way waits as well; one that ended does not.
            all[0].state = JobItemState::Running;
            for (item, state) in all[1..4].iter_mut().zip([
                JobItemState::Succeeded,
                JobItemState::Failed,
                JobItemState::Cancelled,
            ]) {
                item.state = state;
                item.finished_at = Some(start);
            }
        }
        db.store.jobs().insert(job).await.unwrap();
        for item in &all {
            db.store.job_items().insert(item).await.unwrap();
        }
    }
    let waiting = async |owner: ApiKeyId, sites: &[&str], session: Option<&str>| {
        let sites: Vec<String> = sites.iter().map(|site| (*site).to_owned()).collect();
        let jobs = db.store.jobs();
        let found = jobs.waiting_on_sites(owner, &sites, session).await.unwrap();
        let before: Vec<(String, i64)> = sqlx::query_as(WAITING_BEFORE_F316)
            .bind(owner.as_uuid())
            .bind(&sites)
            .bind(session)
            .fetch_all(db.store.pool())
            .await
            .unwrap();
        let before = before.into_iter();
        let before = before.map(|(site, pages)| (site, u64::try_from(pages).unwrap()));
        let found: HashMap<String, u64> = found.into_iter().collect();
        assert_eq!(found, before.collect(), "{sites:?} {session:?}");
        found
    };
    let these = |counts: &[(&str, u64)]| -> HashMap<String, u64> {
        let named = |(site, count): &(&str, u64)| ((*site).to_owned(), *count);
        counts.iter().map(named).collect()
    };
    // Of the first two of the batch, one of each flow and one of the paused
    // batch; of the second one of the batch, one of a flow and the crawl's
    // three. A site named twice is counted once.
    let found = waiting(key.id, &[a, b, a, "none.example"], None).await;
    assert_eq!(found, these(&[(a, 5), (b, 5)]));
    let found = waiting(key.id, &[a, b, c], Some("order-17")).await;
    assert_eq!(found, these(&[(a, 1), (c, 1)]));
    assert_eq!(waiting(other.id, &[a, b], None).await, these(&[(a, 2)]));
    assert_eq!(waiting(key.id, &[], None).await, these(&[]));
    assert_eq!(waiting(idle.id, &[a, b], None).await, these(&[]));
}

/// F316: a fetch's advisory reads the waiting items of its own site alone,
/// and sorts none of them. The query is the committed one, as in the tests
/// above.
#[tokio::test]
async fn what_waits_on_a_site_is_counted_without_the_items_of_others() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    for _ in 0..3 {
        let one = job(key.id, start, 5000);
        db.store.jobs().insert(&one).await.unwrap();
        // 4 990 items of one site and ten of another.
        sqlx::query(
            "INSERT INTO job_items (id, job_id, seq, state, input, site, created_at) \
             SELECT gen_random_uuid(), $1, n, 'queued', '{}'::jsonb, \
                    CASE WHEN n % 500 = 0 THEN 'few.example' ELSE 'many.example' END, now() \
             FROM generate_series(1, 5000) AS n",
        )
        .bind(one.id.as_uuid())
        .execute(db.store.pool())
        .await
        .unwrap();
    }
    sqlx::query("VACUUM ANALYZE jobs, job_items")
        .execute(db.store.pool())
        .await
        .unwrap();
    let query = committed_query(r#"AS "pages!""#);
    for (site, pages) in [("few.example", 30), ("many.example", 14_970)] {
        let sites = [site.to_owned()];
        let jobs = db.store.jobs();
        let waiting = jobs.waiting_on_sites(key.id, &sites, None).await.unwrap();
        assert_eq!(waiting, [(site.to_owned(), pages)]);
        let plan: serde_json::Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "EXPLAIN (ANALYZE, FORMAT JSON) {query}"
        )))
        .bind(key.id.as_uuid())
        .bind(&sites[..])
        .bind(None::<&str>)
        .fetch_one(db.store.pool())
        .await
        .unwrap();
        let mut nodes = vec![&plan[0]["Plan"]];
        let (mut read, mut sorted) = (0.0, 0.0);
        while let Some(node) = nodes.pop() {
            nodes.extend(node["Plans"].as_array().into_iter().flatten());
            let of = |name: &str| node[name].as_f64().unwrap_or_default();
            let rows = of("Actual Rows") * of("Actual Loops");
            if node["Relation Name"] == "job_items" {
                read += rows + of("Rows Removed by Filter") * of("Actual Loops");
            }
            if node["Node Type"]
                .as_str()
                .is_some_and(|kind| kind.contains("Sort"))
            {
                sorted += rows;
            }
        }
        // As many as are counted, and a row for each job that is sorted.
        #[allow(clippy::cast_precision_loss)] // A count of a few thousand.
        let counted = pages as f64;
        assert!((read - counted).abs() < 1.0, "{site}: {read} read: {plan}");
        assert!(sorted <= 3.0, "{site}: {sorted} sorted: {plan}");
    }
}

/// F363: how many pages an open crawl may still ask for is told from the
/// job's own count of its items: the items, up to a hundred thousand, are not
/// read. The count is the items' at every moment, also while pages are added.
#[tokio::test]
async fn what_an_open_crawl_has_left_is_told_without_its_items() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let crawl = Job {
        kind: JobKind::Crawl,
        spec: serde_json::json!({ "seeds": ["https://a.example/"], "max_pages": 500 }),
        ..job(key.id, start, 0)
    };
    let jobs = db.store.jobs();
    jobs.create(&crawl, &[], start).await.unwrap();
    let worker = Uuid::now_v7();
    let until = start + SignedDuration::from_mins(1);
    assert_eq!(
        jobs.claim(worker, start, until, 1, &[])
            .await
            .unwrap()
            .len(),
        1
    );
    let left = async || {
        let open = jobs.open_crawls_of_key(key.id, None, 1000).await.unwrap();
        open.iter().map(|crawl| crawl.left).collect::<Vec<_>>()
    };
    assert_eq!(left().await, [500]);

    let adding = async {
        for item in items(&crawl, &["a.example"; 200]) {
            let lease = Lease::new(crawl.id, worker);
            db.store.job_items().append(lease, &item).await.unwrap();
        }
    };
    let watching = async {
        loop {
            let (total, there): (i64, i64) = sqlx::query_as(
                "SELECT items_total::bigint, \
                        (SELECT count(*) FROM job_items WHERE job_id = jobs.id) \
                 FROM jobs WHERE id = $1",
            )
            .bind(crawl.id.as_uuid())
            .fetch_one(db.store.pool())
            .await
            .unwrap();
            assert_eq!(total, there);
            if there == 200 {
                break;
            }
        }
    };
    tokio::join!(adding, watching);
    assert_eq!(left().await, [300]);

    let plan: serde_json::Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (FORMAT JSON) {}",
        committed_query(r#"AS "left!""#)
    )))
    .bind(key.id.as_uuid())
    .bind(None::<&str>)
    .bind(1000_i64)
    .fetch_one(db.store.pool())
    .await
    .unwrap();
    assert!(!plan.to_string().contains("job_items"), "{plan}");
}

/// F40: the one query for a page of items reads of each what the queries
/// for its request read one by one, every column of them.
#[tokio::test]
async fn a_page_of_items_comes_with_all_that_is_stored_of_their_requests() {
    let db = TestDb::migrated().await;
    let store = &db.store;
    let key = common::seed_key(store).await;
    let persona = common::seed_persona(store).await;
    let start = now();
    let job = job(key.id, start, 4);
    let mut stored = items(&job, &["a.example", "b.example", "c.example", "d.example"]);
    store.jobs().create(&job, &stored, start).await.unwrap();

    // The first: a result with every column set, after a persona's attempt
    // and one of level 0, which is nobody's.
    let block: Block = serde_json::from_value(serde_json::json!({
        "vendor": "cloudflare", "type": "challenge", "confidence": 0.95,
        "evidence": ["header:cf-mitigated=challenge"],
    }))
    .unwrap();
    let mut request = common::request(Some(key.id));
    request.job_id = Some(job.id);
    request.session_id = Some(SessionId::new("order-17").unwrap());
    store.requests().insert(&request).await.unwrap();
    for n in [2, 1] {
        let attempt = Attempt {
            id: AttemptId::new(),
            request_id: request.id,
            n,
            persona_id: (n == 1).then_some(persona.id),
            engine: (n == 1).then_some(Engine::Firefox),
            exit: (n == 2).then_some(Exit::Host),
            render: Render::Browser,
            started_at: start,
            finished_at: start + SignedDuration::from_micros(8_400_001),
            status: Some(503),
            final_url: Some("https://a.example/?q=\u{e9}\"".to_owned()),
            redirects: vec!["https://a.example/".to_owned()],
            truncated: true,
            outcome: Outcome::ProviderError,
            block: Some(block.clone()),
            timing: Timing {
                dns_ms: Some(12),
                total_ms: 8_400,
                ..Timing::default()
            },
            seed: Some(kage_core::seed::Seed::from_u64(u64::MAX)),
            reason: Some("server_error".to_owned()),
            patience_ms: Some(41_200),
            is_final: false,
        };
        store.attempts().insert(&attempt).await.unwrap();
    }
    let record = FetchRecord {
        id: ResultId::new(),
        request_id: request.id,
        outcome: Outcome::ProviderError,
        status: Some(503),
        headers: serde_json::from_value(serde_json::json!([
            { "name": "content-type", "value": "text/html" }
        ]))
        .unwrap(),
        final_url: Some("https://a.example/".to_owned()),
        redirects: vec!["https://a.example/old".to_owned()],
        truncated: true,
        extract: Some(serde_json::json!({ "price": 12.50, "big": 9_007_199_254_740_993_u64 })),
        xhr: Some(serde_json::json!([])),
        artifacts: vec![ArtifactRef {
            kind: ArtifactKind::DomHtml,
            id: ArtifactId::new(),
        }],
        persona: Some(PersonaSummary {
            id: persona.id,
            engine: Engine::Firefox,
            claimed_os: persona.claimed_os,
            country: persona.country,
        }),
        block: Some(block),
        cached: true,
        cached_at: Some(start),
        reason: Some("server_error".to_owned()),
        visit: Visit {
            side_effects: vec!["resize".to_owned()],
            ..Visit::default()
        },
        reading: Some(serde_json::json!({ "links": [] })),
        created_at: start + SignedDuration::from_secs(9),
    };
    store.results().insert(&record).await.unwrap();
    // The second: a request without a result yet; the third: a request that
    // was never written; the fourth: none.
    let under_way = common::request(Some(key.id));
    store.requests().insert(&under_way).await.unwrap();
    stored[0].request_id = Some(request.id);
    stored[1].request_id = Some(under_way.id);
    stored[2].request_id = Some(kage_core::ids::RequestId::new());
    for item in &stored[..3] {
        assert!(store.job_items().update(item).await.unwrap());
    }

    let read = store.job_items().list_read(job.id, None, 10).await.unwrap();
    let attempts = store.attempts().list_for_request(request.id).await.unwrap();
    assert_eq!(attempts.len(), 2);
    let expected = vec![
        ReadItem {
            item: stored[0].clone(),
            // What a crawl took from the page is its own, and stays behind.
            result: Some(FetchRecord {
                reading: None,
                ..record
            }),
            attempts,
            level: Some(request.level),
            session_id: request.session_id,
        },
        ReadItem {
            level: Some(under_way.level),
            ..ReadItem::from(stored[1].clone())
        },
        ReadItem::from(stored[2].clone()),
        ReadItem::from(stored[3].clone()),
    ];
    assert_eq!(read, expected);
    // The same pages as the items alone.
    let page = store
        .job_items()
        .list_read(job.id, Some(0), 2)
        .await
        .unwrap();
    assert_eq!(page, expected[1..3]);
}

/// F686: a result with an extraction is read back as it was stored, by
/// itself and in a page of its job's items.
#[tokio::test]
async fn an_extraction_is_read_back_as_it_was_stored() {
    let db = TestDb::migrated().await;
    let store = &db.store;
    let key = common::seed_key(store).await;
    let start = now();
    // The deepest block the extraction takes from a page.
    let block = (1..=1000)
        .map(|depth| format!("{}1{}", r#"{"a":"#.repeat(depth), "}".repeat(depth)))
        .map_while(|block| serde_json::from_str::<serde_json::Value>(&block).ok())
        .last()
        .unwrap();
    let job = job(key.id, start, 2);
    let mut stored = items(&job, &["a.example", "b.example"]);
    store.jobs().create(&job, &stored, start).await.unwrap();
    let mut records = Vec::new();
    for (item, extract) in stored.iter_mut().zip([
        serde_json::json!({ "jsonld": [block] }),
        serde_json::json!({ "title": "b" }),
    ]) {
        let mut request = common::request(Some(key.id));
        request.job_id = Some(job.id);
        store.requests().insert(&request).await.unwrap();
        item.request_id = Some(request.id);
        assert!(store.job_items().update(item).await.unwrap());
        let record = FetchRecord {
            id: ResultId::new(),
            request_id: request.id,
            outcome: Outcome::Ok,
            status: Some(200),
            headers: Vec::new(),
            final_url: None,
            redirects: Vec::new(),
            truncated: false,
            extract: Some(extract),
            xhr: None,
            artifacts: Vec::new(),
            persona: None,
            block: None,
            cached: false,
            cached_at: None,
            reason: None,
            visit: Visit::default(),
            reading: None,
            created_at: start,
        };
        store.results().insert(&record).await.unwrap();
        records.push(record);
    }

    for record in &records {
        let results = store.results();
        let by_id = results.get(record.id).await.unwrap();
        assert_eq!(by_id.as_ref(), Some(record));
        let by_request = results.get_by_request(record.request_id).await.unwrap();
        assert_eq!(by_request.as_ref(), Some(record));
    }
    let read = store.job_items().list_read(job.id, None, 10).await.unwrap();
    let read: Vec<_> = read.into_iter().filter_map(|read| read.result).collect();
    assert_eq!(read, records);
}

/// F268: items a job's deadline ends say each what it waited for itself;
/// one nothing is said of says what the job says. What is not of the job,
/// or not waiting, is not touched by what is said of it.
#[tokio::test]
async fn queued_items_end_each_with_its_own_error() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let start = now();
    let parent = job(key.id, start, 4);
    let all = items(
        &parent,
        &["a.example", "a.example", "b.example", "b.example"],
    );
    db.store.jobs().create(&parent, &all, start).await.unwrap();
    let repo = db.store.job_items();
    let held = common::hold(&db.store, parent.id, start).await;
    assert!(repo.start(held, all[3].id, None, start).await.unwrap());
    let own = HashMap::from([
        (all[0].id, "expired: no_persona".to_owned()),
        (all[1].id, "expired: budget_exhausted".to_owned()),
        (all[3].id, "expired: domain_paused".to_owned()),
        (JobItemId::new(), "expired: nobody's".to_owned()),
    ]);
    let after = repo
        .end_queued(
            held,
            JobItemState::Failed,
            Some("expired: waiting"),
            &own,
            start,
        )
        .await
        .unwrap();
    assert_eq!((after.items_failed, after.items_pending()), (3, 1));
    let listed = repo.list(parent.id, None, 10).await.unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|item| (item.state, item.error.as_deref()))
            .collect::<Vec<_>>(),
        [
            (JobItemState::Failed, Some("expired: no_persona")),
            (JobItemState::Failed, Some("expired: budget_exhausted")),
            (JobItemState::Failed, Some("expired: waiting")),
            (JobItemState::Running, None),
        ]
    );
}

/// The limits every write that came since the last look ran under, as
/// `w<lock_timeout>_<statement_timeout>`.
async fn limits_seen(db: &TestDb) -> Vec<String> {
    let seen: Vec<String> = sqlx::query_scalar(
        "SELECT sequencename::text FROM pg_sequences
         WHERE sequencename LIKE 'w%' AND last_value IS NOT NULL ORDER BY 1",
    )
    .fetch_all(db.store.pool())
    .await
    .unwrap();
    for name in &seen {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "ALTER SEQUENCE {name} RESTART"
        )))
        .execute(db.store.pool())
        .await
        .unwrap();
    }
    seen
}

/// F365: what is written of a site's answer, and all a runner writes under
/// its job's lease while its pages are under way, waits out a lock that cuts
/// other statements, or the page would be asked for again. Triggers note the
/// limits each write really runs under, in sequences, which a rollback does
/// not take back.
#[tokio::test]
async fn what_follows_an_answer_waits_longer_for_a_lock_than_what_comes_before_it() {
    const ORDINARY: &str = "w0_30s";
    const PATIENT: &str = "w0_10min";
    let db = TestDb::migrated().await;
    let server = async |options: &str| {
        Store::connect(&DatabaseConfig {
            url: Secret::new(format!("{}{options}", db.url)),
            max_connections: 2,
            connect_timeout: HumanDuration::from_secs(20),
        })
        .await
        .unwrap()
    };
    let store = server("").await;
    let key = common::seed_key(&db.store).await;
    let persona = common::seed_persona(&db.store).await;
    let at = now();
    let mine = job(key.id, at, 2);
    let all = items(&mine, &["a.example", "b.example"]);
    db.store.jobs().create(&mine, &all, at).await.unwrap();
    let lease = common::hold(&db.store, mine.id, at).await;
    sqlx::raw_sql(
        "CREATE SEQUENCE w0_30s; CREATE SEQUENCE w0_10min; CREATE SEQUENCE w10min_0;
         CREATE SEQUENCE w0_20min; CREATE SEQUENCE w0_0; CREATE SEQUENCE w1s_30s;
         CREATE FUNCTION note() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             PERFORM nextval('w' || current_setting('lock_timeout') || '_'
                             || current_setting('statement_timeout'));
             RETURN NULL; END $$;
         DO $$ DECLARE t text; BEGIN
             FOREACH t IN ARRAY ARRAY['requests', 'attempts', 'results', 'artifacts',
                 'persona_domain_state', 'domain_breakers', 'jobs',
                 'job_items', 'crawl_frontier', 'webhook_deliveries',
                 'site_scouts'] LOOP
                 EXECUTE format('CREATE TRIGGER note BEFORE INSERT OR UPDATE OR DELETE ON %I
                                 EXECUTE FUNCTION note()', t);
             END LOOP; END $$;",
    )
    .execute(db.store.pool())
    .await
    .unwrap();
    macro_rules! limits {
        ($limits:expr, $call:expr) => {{
            let written = $call.await.unwrap();
            assert_eq!(limits_seen(&db).await, [$limits], stringify!($call));
            written
        }};
    }

    // Before a site is asked: the caller is told, and nothing is lost.
    let page = common::request(Some(key.id));
    limits!(ORDINARY, store.requests().insert(&page));
    let mut of_mine = common::request(Some(key.id));
    of_mine.job_id = Some(mine.id);
    limits!(ORDINARY, store.requests().insert_under(&of_mine, lease));
    // The flow that waits for these gives up after 10 s: patience is of no use.
    limits!(ORDINARY, store.requests().mark_acted(page.id, None, at));
    limits!(ORDINARY, store.requests().unmark_acted(page.id, None, at));
    let states = store.persona_domain_state();
    limits!(ORDINARY, states.modify(persona.id, "a.example", |_| ()));
    let breakers = store.domain_breakers();
    limits!(ORDINARY, breakers.modify("a.example", at, |_| ()));
    let later = job(key.id, at, 0);
    limits!(ORDINARY, store.jobs().create(&later, &[], at));

    // A fetch that outlasts its caller is carried on as a job.
    let carried = job(key.id, at, 0);
    let until = at + SignedDuration::from_hours(1);
    let token = Uuid::now_v7();
    limits!(
        PATIENT,
        store.jobs().create_leased(&carried, &[], at, token, until)
    );

    // What an attempt and its answer came to.
    limits!(PATIENT, states.settle(persona.id, "a.example", |_| ()));
    limits!(PATIENT, breakers.settle("b.example", at, |_| ()));
    limits!(PATIENT, breakers.settle_known("a.example", |_| ()));
    let unknown = breakers.settle_known("c.example", |_| ()).await.unwrap();
    assert_eq!(unknown, None);
    assert!(limits_seen(&db).await.is_empty(), "nothing is written");
    assert_eq!(breakers.get("c.example").await.unwrap(), None);
    let attempt = Attempt {
        id: AttemptId::new(),
        request_id: page.id,
        n: 1,
        persona_id: Some(persona.id),
        engine: Some(persona.engine),
        exit: None,
        render: Render::Http,
        started_at: at,
        finished_at: at,
        status: Some(200),
        final_url: None,
        redirects: Vec::new(),
        truncated: false,
        outcome: Outcome::Ok,
        block: None,
        timing: Timing::default(),
        seed: None,
        reason: None,
        patience_ms: None,
        is_final: false,
    };
    limits!(PATIENT, store.attempts().insert(&attempt));
    let result_of = |request_id| FetchRecord {
        id: ResultId::new(),
        request_id,
        outcome: Outcome::Ok,
        status: Some(200),
        headers: Vec::new(),
        final_url: None,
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
        reading: None,
        created_at: at,
    };
    limits!(PATIENT, store.results().insert(&result_of(page.id)));
    let mut captured = common::request(Some(key.id));
    captured.job_id = Some(mine.id);
    limits!(PATIENT, store.requests().insert_answered(&captured, None));
    let result = result_of(captured.id);
    limits!(PATIENT, store.results().insert_under(&result, lease));
    let dir = tempfile::tempdir().unwrap();
    let archive = ArtifactStore::new(
        store.clone(),
        &ArtifactsConfig {
            dir: dir.path().to_path_buf(),
            retention_days: 1,
            gzip_min_bytes: 1024,
            sweep_interval: HumanDuration::from_hours(1),
        },
    );
    let body = NewArtifact {
        kind: ArtifactKind::RawBody,
        content_type: "text/html",
        request_id: Some(page.id),
        bytes: b"<p>read</p>",
    };
    limits!(PATIENT, archive.put(body, at));
    let scouts = store.site_scouts();
    limits!(PATIENT, scouts.set("a.example", persona.id, at));
    limits!(PATIENT, scouts.clear("a.example", persona.id));

    // What a runner writes while its pages are under way.
    let jobs = store.jobs();
    let nothing = serde_json::json!({});
    limits!(
        "w1s_30s",
        jobs.renew(lease, at + SignedDuration::from_hours(1), PATIENCE)
    );
    limits!(PATIENT, jobs.set_paused(lease, None));
    limits!(PATIENT, jobs.set_visitors(lease, &nothing));
    limits!(PATIENT, jobs.set_crawl(lease, &nothing));
    let of_job = store.job_items();
    let mut grown = all[0].clone();
    grown.id = JobItemId::new();
    limits!(PATIENT, of_job.append(lease, &grown));
    limits!(PATIENT, of_job.start(lease, all[0].id, None, at));
    limits!(PATIENT, of_job.defer(lease, all[0].id, None, None));
    let mut over = all[0].clone();
    over.state = JobItemState::Succeeded;
    limits!(PATIENT, of_job.finish(lease, &over));
    let frontier = store.crawl_frontier();
    let waiting = [waiting_page(mine.id, 0, at)];
    limits!(PATIENT, frontier.save(lease, &waiting));
    limits!(PATIENT, frontier.claim(lease, 0, all[1].id));
    let told = delivery(&mine, WebhookEvent::JobProgress, "https://hook.example", at);
    limits!(PATIENT, store.webhooks().enqueue(&told));
    // The end of the items that wait: no size a limit could be chosen for,
    // but the same patience for the lock.
    let own = HashMap::new();
    limits!(
        "w10min_0",
        of_job.end_queued(lease, JobItemState::Cancelled, None, &own, at)
    );
    limits!(PATIENT, jobs.release(lease, None));
    let lease = common::hold(&db.store, mine.id, at).await;
    limits_seen(&db).await;
    limits!(PATIENT, jobs.finish(lease, JobState::Partial, None, at));

    // An operator who lets every statement run longer is not cut sooner here.
    for (own, limits) in [("20min", "w0_20min"), ("0", "w0_0")] {
        let store = server(&format!("?options[statement_timeout]={own}")).await;
        let page = common::request(Some(key.id));
        store.requests().insert(&page).await.unwrap();
        limits_seen(&db).await;
        limits!(limits, store.results().insert(&result_of(page.id)));
    }
}

/// F381: a cache entry goes with the result it serves, and what looks for
/// it reads an index, not the whole cache for every result deleted.
#[tokio::test]
async fn deleting_a_result_finds_its_cache_entry_by_an_index() {
    let db = TestDb::migrated().await;
    let key = common::seed_key(&db.store).await;
    let request = fetched(&db.store, key.id, None, now()).await;
    let mut session = sqlx::PgConnection::connect(&db.url).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO response_cache (cache_key, url_key, result_id, cached_at, expires_at)
         SELECT n::text, 'https://example.org/', id, now(), now()
         FROM results, generate_series(1, 20) AS n;
         INSERT INTO requests (id, url, method, domain, level, spec, created_at)
         SELECT gen_random_uuid(), 'https://example.org/', 'GET', 'example.org', 1, '{}',
                now() FROM generate_series(1, 5000);
         INSERT INTO results (id, request_id, outcome, headers, redirects, artifacts, created_at)
         SELECT gen_random_uuid(), r.id, 'ok', '[]', '{}', '[]', now() FROM requests r
         WHERE NOT EXISTS (SELECT 1 FROM results WHERE request_id = r.id);
         INSERT INTO response_cache (cache_key, url_key, result_id, cached_at, expires_at)
         SELECT id::text, 'https://example.org/', id, now(), now() FROM results;
         ANALYZE response_cache; ANALYZE results;",
    )
    .execute(&mut session)
    .await
    .unwrap();

    let mut transaction = session.begin().await.unwrap();
    sqlx::query("DELETE FROM results WHERE request_id = $1")
        .bind(request.as_uuid())
        .execute(&mut *transaction)
        .await
        .unwrap();
    let (whole, by_index, deleted): (i64, i64, i64) = sqlx::query_as(
        "SELECT seq_scan, idx_scan, n_tup_del FROM pg_stat_xact_user_tables
         WHERE relname = 'response_cache'",
    )
    .fetch_one(&mut *transaction)
    .await
    .unwrap();
    assert_eq!((whole, deleted), (0, 21), "{by_index} by an index");
    assert!(by_index > 0);
}
