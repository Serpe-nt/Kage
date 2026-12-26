// try: two thousand turns of every kind against Postgres, then the books of each persona's day are balanced
// crate: kage-scheduler
// limit: 10m
//! The scheduler and the pipeline over the store, as the server runs them,
//! with a site of the try's own in place of the browsers: it says what each
//! attempt came to and counts every page it was asked. First one turn of
//! each kind by itself, then two thousand at once, from a seed that is
//! printed (`QA3_SEED` sets another; it fixes the plan, not the order in
//! which the turns meet). At the end `requests_today` of every persona on
//! every site equals the pages that site was asked, no persona, seat or
//! trial is held.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    missing_docs
)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use common::lab::{FAST, Lab};
use common::{blocked, noon, ok, timed_out, unopened};
use jiff::SignedDuration;
use kage_core::alert::AlertSink;
use kage_core::domain::{BreakerState, Level, Render};
use kage_core::ids::PersonaId;
use kage_core::outcome::Outcome;
use kage_core::pacing::{Distribution, IntRange, PacingProfile, Uniform};
use kage_core::persona::place;
use kage_core::policy::{PacingRequest, PolicyStore};
use kage_core::schedule::planner::Work;
use kage_core::schedule::politeness::Courtesy;
use kage_core::schedule::queue::Priority;
use kage_core::seed::Seed;
use kage_proxy::{Clock, TokioClock};
use kage_scheduler::executor::{CONTEXT_BUSY, CONTEXT_CONFLICT, STORE_UNAVAILABLE};
use kage_scheduler::{
    AttemptExecutor, AttemptJob, AttemptOutput, Backend, FetchOrder, FetchReport, Pipeline,
    PipelineSettings, PlainJob, Scheduler, StoreBackend, Synchronous, Verdicts, cooldown_rules,
    planner_rules,
};
use kage_store::Store;
use tokio::sync::{Notify, oneshot};
use url::Url;

const TURNS: usize = 2000;
const WORKERS: usize = 24;
const PERSONAS: usize = 6;
/// Sites with nothing special about them.
const ORDINARY: u64 = 80;
/// Sites whose pause is over when the turns begin: the first one asks as the
/// trial.
const HALF_OPEN: u64 = 150;
/// Sites that are paused all along.
const PAUSED: u64 = 5;

fn mix(value: u64) -> u64 {
    let mut z = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Draws from a seed.
struct Draw(u64);

impl Draw {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        mix(self.0) % bound
    }
}

/// What the site makes of one attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Answered,
    Blocked,
    TimedOut,
    Unopened,
    Busy,
    Conflict,
    StoreAway,
}

impl Fate {
    /// Whether the site was asked for its page.
    const fn asks(self) -> bool {
        matches!(self, Self::Answered | Self::Blocked | Self::TimedOut)
    }
}

/// The site, in place of the browsers: the first letter of a path says what
/// happens there, `t<turn>` leaves it to the seed.
#[derive(Debug, Default)]
struct Site {
    seed: u64,
    /// Pages each persona asked of each host.
    asked: Mutex<BTreeMap<(PersonaId, String), u32>>,
    /// Attempts per host, whether they asked for a page or not.
    calls: Mutex<BTreeMap<String, u32>>,
    fates: Mutex<BTreeMap<String, u32>>,
    /// Turns that had an attempt.
    attempted: Mutex<BTreeSet<usize>>,
    /// Turns whose caller has hung up.
    gone: Mutex<BTreeSet<usize>>,
    /// Attempts that asked the site and ended after their caller had gone.
    finished_alone: AtomicUsize,
    plain: AtomicUsize,
    slow_began: Notify,
}

impl Site {
    fn asked_of(&self, host: &str) -> u32 {
        let asked = self.asked.lock().unwrap();
        asked
            .iter()
            .filter(|((_, at), _)| at == host)
            .map(|(_, pages)| pages)
            .sum()
    }

    fn calls_of(&self, host: &str) -> u32 {
        self.calls.lock().unwrap().get(host).copied().unwrap_or(0)
    }
}

#[async_trait]
impl AttemptExecutor for Site {
    async fn run(&self, job: &AttemptJob) -> AttemptOutput {
        let path = job.url.path().trim_start_matches('/').to_owned();
        let turn: Option<usize> = path.strip_prefix('t').and_then(|rest| rest.parse().ok());
        let mut draw = Draw(mix(
            self.seed ^ ((turn.unwrap_or(0) as u64) << 8) ^ u64::from(job.n)
        ));
        let fate = match path.chars().next() {
            Some('t') => match draw.below(100) {
                0..62 => Fate::Answered,
                62..69 => Fate::Blocked,
                // A trial that times out rightly holds until its own time
                // is up, so a half-open site never does that here.
                69..75 if job.domain.starts_with("half") => Fate::Answered,
                69..75 => Fate::TimedOut,
                75..84 => Fate::Unopened,
                84..90 => Fate::Busy,
                90..95 => Fate::Conflict,
                _ => Fate::StoreAway,
            },
            Some('b') => Fate::Blocked,
            Some('u') => Fate::Unopened,
            Some('y') => Fate::Busy,
            Some('c') => Fate::Conflict,
            Some('s') => Fate::StoreAway,
            _ => Fate::Answered,
        };
        *self.calls.lock().unwrap().entry(job.domain.clone()).or_default() += 1;
        *self.fates.lock().unwrap().entry(format!("{fate:?}")).or_default() += 1;
        if fate.asks() {
            let who = (job.persona.id, job.domain.clone());
            *self.asked.lock().unwrap().entry(who).or_default() += 1;
        }
        if let Some(turn) = turn {
            self.attempted.lock().unwrap().insert(turn);
        }
        let took = if path.starts_with('w') {
            self.slow_began.notify_one();
            500
        } else {
            1 + draw.below(8)
        };
        tokio::time::sleep(Duration::from_millis(took)).await;
        if fate.asks() && turn.is_some_and(|turn| self.gone.lock().unwrap().contains(&turn)) {
            self.finished_alone.fetch_add(1, Ordering::Relaxed);
        }
        let failed = |reason: &str| {
            AttemptOutput::failed(Outcome::ProviderError, reason, Courtesy::NotTheSite)
        };
        let mut output = match fate {
            Fate::Answered => ok(),
            Fate::Blocked => blocked(Outcome::Forbidden, 1.0),
            Fate::TimedOut => timed_out(),
            Fate::Unopened => unopened(),
            Fate::Busy => failed(CONTEXT_BUSY),
            Fate::Conflict => failed(CONTEXT_CONFLICT),
            Fate::StoreAway => failed(STORE_UNAVAILABLE),
        };
        if output.final_url.is_some() {
            output.final_url = Some(job.url.to_string());
        }
        output
    }

    async fn plain(&self, _job: &PlainJob) -> AttemptOutput {
        self.plain.fetch_add(1, Ordering::Relaxed);
        ok()
    }
}

/// Pacing that leaves the turns to meet as fast as they can, with as many
/// seats on a site as `seats`.
fn pacing(seats: u32) -> PacingProfile {
    PacingProfile {
        gap_ms: Distribution::Uniform(Uniform { min: 1.0, max: 4.0 }),
        burst_pages: IntRange { min: 50, max: 50 },
        burst_break_ms: Distribution::Uniform(Uniform { min: 0.0, max: 0.0 }),
        daily_cap_per_persona_per_domain: 100_000,
        domain_concurrency: seats,
        domain_rpm: 1_000_000,
        visit_bursts: None,
        visit_break_ms: None,
        rest_ms: None,
    }
}

fn check<T: PartialEq + Debug>(
    failures: &mut Vec<String>,
    number: u8,
    what: &str,
    seen: T,
    wanted: T,
) {
    if seen == wanted {
        println!("PASS {number}: {what}: {seen:?}");
    } else {
        let line = format!("{number}: {what}: expected {wanted:?}, seen {seen:?}");
        println!("FAIL {line}");
        failures.push(line);
    }
}

struct World {
    store: Store,
    policies: Arc<PolicyStore>,
    clock: Arc<dyn Clock>,
    backend: Arc<StoreBackend>,
    scheduler: Arc<Scheduler>,
    verdicts: Arc<Verdicts>,
    pipeline: Pipeline,
    site: Arc<Site>,
    seed: u64,
    /// Every host a turn was made for.
    hosts: Mutex<BTreeSet<String>>,
    tallies: Mutex<BTreeMap<String, u32>>,
    /// Turns that ended in a way no turn should.
    odd: Mutex<Vec<String>>,
}

impl World {
    fn tally(&self, what: String) {
        *self.tallies.lock().unwrap().entry(what).or_default() += 1;
    }

    fn odd(&self, what: String) {
        self.odd.lock().unwrap().push(what);
    }

    fn order(&self, host: &str, path: &str, seats: u32) -> FetchOrder {
        self.hosts.lock().unwrap().insert(host.to_owned());
        let url = Url::parse(&format!("https://{host}/{path}")).unwrap();
        let mut order = FetchOrder::get(url, Priority::Sync);
        order.pacing = Some(PacingRequest::Custom(pacing(seats)));
        order
    }

    fn work(&self, host: &str, priority: Priority, seats: u32) -> Work {
        self.hosts.lock().unwrap().insert(host.to_owned());
        let policies = self.policies.current();
        let policy = policies.domains.resolve(host);
        let rules = self.verdicts.breaker_rules(host);
        Work {
            domain: host.to_owned(),
            priority,
            render: Render::Browser,
            pin: None,
            exclude: Vec::new(),
            avoid: Vec::new(),
            engines: policy.engines.clone(),
            countries: policy.countries.clone(),
            prefer_countries: Vec::new(),
            visitors: None,
            pacing: pacing(seats),
            active_hours: policy.active_hours,
            breaker_threshold: rules.threshold,
            breaker_pause: rules.pause,
            retry_pause: None,
            not_before: None,
            give_up_at: None,
            wall_ends: None,
            plain: false,
            scout: false,
            legs: Vec::new(),
        }
    }

    /// One fetch that ends inside its wall time.
    async fn fetched(&self, order: FetchOrder) -> Option<Box<FetchReport>> {
        let url = order.url.to_string();
        let ran = tokio::time::timeout(Duration::from_secs(20), self.pipeline.fetch_sync(order));
        match ran.await {
            Ok(Ok(Synchronous::Finished(report))) => Some(report),
            Ok(Ok(Synchronous::Overflowed(_))) => {
                self.odd(format!("{url}: outlasted its wall time"));
                None
            }
            Ok(Err(error)) => {
                self.odd(format!("{url}: {error}"));
                None
            }
            Err(_) => {
                self.odd(format!("{url}: no answer in 20 s"));
                None
            }
        }
    }

    /// One of the two thousand.
    async fn turn(&self, turn: usize) {
        let mut draw = Draw(mix(self.seed.wrapping_add(turn as u64)));
        let host = match draw.below(100) {
            0..5 => format!("paused{}.example", draw.below(PAUSED)),
            5..30 => format!("half{}.example", draw.below(HALF_OPEN)),
            _ => format!("d{}.example", draw.below(ORDINARY)),
        };
        let kind = draw.below(100);
        if kind < 75 {
            let mut order = self.order(&host, &format!("t{turn}"), 10);
            order.level = if draw.below(2) == 0 {
                Level::Fast
            } else {
                Level::Human
            };
            order.max_retries = Some(u32::try_from(draw.below(3)).unwrap());
            if kind < 55 {
                if let Some(report) = self.fetched(order).await {
                    let reason = report.reason.as_deref().unwrap_or("-");
                    self.tally(format!("fetched: {:?} {reason}", report.outcome));
                }
                return;
            }
            // The caller hangs up at a moment of its own.
            let patience = Duration::from_millis(draw.below(60));
            let ran = tokio::time::timeout(patience, self.pipeline.fetch_sync(order)).await;
            if ran.is_err() {
                self.site.gone.lock().unwrap().insert(turn);
                self.tally("caller: hung up".to_owned());
            } else {
                self.tally("caller: had its answer before it would have hung up".to_owned());
            }
            return;
        }
        let priority = if draw.below(2) == 0 {
            Priority::Sync
        } else {
            Priority::Job
        };
        let work = self.work(&host, priority, 10);
        let patience = if kind < 87 {
            Duration::from_secs(10)
        } else {
            Duration::from_millis(draw.below(20))
        };
        match tokio::time::timeout(patience, self.scheduler.acquire(work)).await {
            Ok(Ok(grant)) => {
                // Granted, and dropped before its attempt began.
                drop(grant);
                self.tally("scheduler: granted and dropped unbegun".to_owned());
            }
            Ok(Err(refused)) => self.tally(format!("scheduler: refused {:?}", refused.reason)),
            Err(_) => self.tally("scheduler: left the queue".to_owned()),
        }
    }

    /// Waits until no request is open and nothing waits or runs.
    async fn quiet(&self) -> Result<(), String> {
        let mut still = 0;
        let mut last = String::new();
        for _ in 0..600 {
            let open: i64 =
                sqlx::query_scalar("SELECT count(*) FROM requests WHERE finished_at IS NULL")
                    .fetch_one(self.store.pool())
                    .await
                    .unwrap();
            let running = self.scheduler.in_flight(Render::Browser)
                + self.scheduler.in_flight(Render::Http);
            let waiting =
                self.scheduler.depth(Priority::Sync) + self.scheduler.depth(Priority::Job);
            last = format!("{open} requests open, {running} attempts in flight, {waiting} waiting");
            if open == 0 && running == 0 && waiting == 0 {
                still += 1;
                if still == 5 {
                    return Ok(());
                }
            } else {
                still = 0;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(last)
    }

    /// The pages stored for a host, over all personas.
    async fn counted(&self, host: &str) -> u32 {
        let states = self
            .store
            .persona_domain_state()
            .list_for_domain(host)
            .await
            .unwrap();
        states.iter().map(|state| state.requests_today).sum()
    }

    /// The same, once it is `wanted` or 5 s have passed.
    async fn comes_to(&self, host: &str, wanted: u32) -> u32 {
        for _ in 0..100 {
            if self.counted(host).await == wanted {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.counted(host).await
    }

    async fn trial_held(&self, host: &str) -> bool {
        let breaker = self.store.domain_breakers().get(host).await.unwrap();
        breaker.is_some_and(|breaker| breaker.trial_started_at.is_some())
    }

    async fn breaker_state(&self, host: &str) -> Option<BreakerState> {
        let breaker = self.store.domain_breakers().get(host).await.unwrap();
        breaker.map(|breaker| breaker.state)
    }

    /// Opens the breaker of a host as `threshold` blocks did, `ago` before now.
    async fn pause(&self, host: &str, ago: Duration) {
        let rules = self.verdicts.breaker_rules(host);
        let at = self.clock.now() - SignedDuration::try_from(ago).unwrap();
        for _ in 0..rules.threshold {
            self.backend.breaker_block(host, &rules, at).await.unwrap();
        }
        self.hosts.lock().unwrap().insert(host.to_owned());
    }

    /// Every row that differs from what the site was asked.
    async fn books(&self, days: &BTreeMap<PersonaId, jiff::civil::Date>) -> Vec<String> {
        let hosts = self.hosts.lock().unwrap().clone();
        let asked = self.site.asked.lock().unwrap().clone();
        let mut differ = Vec::new();
        let mut seen = BTreeSet::new();
        for host in &hosts {
            let states = self
                .store
                .persona_domain_state()
                .list_for_domain(host)
                .await
                .unwrap();
            for state in states {
                let who = (state.persona_id, host.clone());
                let pages = asked.get(&who).copied().unwrap_or(0);
                if state.requests_today != pages {
                    differ.push(format!(
                        "{host} persona {}: stored {}, asked {pages}",
                        state.persona_id, state.requests_today
                    ));
                }
                if state.requests_today > 0
                    && state.counter_day != days.get(&state.persona_id).copied()
                {
                    differ.push(format!(
                        "{host} persona {}: counted on {:?}",
                        state.persona_id, state.counter_day
                    ));
                }
                seen.insert(who);
            }
        }
        for (who, pages) in &asked {
            if !seen.contains(who) {
                differ.push(format!(
                    "{} persona {}: no row, asked {pages}",
                    who.1, who.0
                ));
            }
        }
        differ
    }

    /// The same, once nothing differs or 10 s have passed.
    async fn balanced(&self, days: &BTreeMap<PersonaId, jiff::civil::Date>) -> Vec<String> {
        for _ in 0..100 {
            if self.books(days).await.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let differ = self.books(days).await;
        for line in differ.iter().take(40) {
            println!("differs: {line}");
        }
        differ
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_books_of_a_personas_day_balance() {
    let seed: u64 = std::env::var("QA3_SEED")
        .ok()
        .and_then(|seed| seed.parse().ok())
        .unwrap_or(66_001);
    println!("seed {seed}");
    // The store, the pool with its proxies and the personas are the lab's;
    // the scheduler, the pipeline and the clock are the try's own.
    let lab = Lab::start(PERSONAS, 149, FAST).await;
    let mut config = lab.config.clone();
    config.scheduler.max_browser_sessions = 32;
    config.scheduler.max_contexts_per_engine = 32;
    config.scheduler.max_http_inflight = 32;
    // A pause for server errors would only make the try wait.
    config.scheduler.server_errors.after = 1_000_000;
    // Noon, so that no persona's day turns while the try runs.
    let clock: Arc<dyn Clock> = Arc::new(TokioClock::starting_at(noon()));
    let store = lab.db.store.clone();
    let backend = Arc::new(StoreBackend::new(
        store.clone(),
        Arc::clone(&lab.pool),
        config.engines,
    ));
    let stored: Arc<dyn Backend> = backend.clone();
    let scheduler = Scheduler::new(
        planner_rules(&config),
        Seed::from_u64(seed),
        Arc::clone(&stored),
        Arc::clone(&clock),
    );
    let alerts: Arc<dyn AlertSink> = lab.alerts.clone();
    let verdicts = Arc::new(Verdicts::new(
        stored,
        Arc::clone(&lab.policies),
        cooldown_rules(&config),
        config.scheduler.breaker_max_pause.get(),
        config.scheduler.breaker_trial_timeout.get(),
        alerts,
        Arc::clone(&clock),
    ));
    let site = Arc::new(Site {
        seed,
        ..Site::default()
    });
    let executor: Arc<dyn AttemptExecutor> = site.clone();
    let pipeline = Pipeline::new(
        Arc::clone(&scheduler),
        executor,
        Arc::clone(&verdicts),
        PipelineSettings::from_config(&config),
    );
    let (_stop, stopped) = oneshot::channel::<()>();
    tokio::spawn(Arc::clone(&scheduler).run(async move {
        let _ = stopped.await;
    }));
    let world = Arc::new(World {
        store,
        policies: Arc::clone(&lab.policies),
        clock,
        backend,
        scheduler,
        verdicts,
        pipeline,
        site: Arc::clone(&site),
        seed,
        hosts: Mutex::default(),
        tallies: Mutex::default(),
        odd: Mutex::default(),
    });
    let days: BTreeMap<PersonaId, jiff::civil::Date> = lab
        .personas
        .iter()
        .map(|persona| (persona.id, place::local_day(noon(), &persona.timezone)))
        .collect();
    let mut failures = Vec::new();

    // --- One turn of each kind, by itself -----------------------------------

    for (path, host) in [("a", "one-ok.example"), ("b", "one-block.example")] {
        let mut order = world.order(host, path, 10);
        order.max_retries = Some(0);
        let report = world.fetched(order).await;
        println!(
            "{host}: {:?}",
            report.map(|report| (report.outcome, report.attempts.len()))
        );
        check(&mut failures, 1, host, world.comes_to(host, 1).await, 1);
    }

    // Waits behind the site's one seat, whose visitor is on a page, and its
    // caller goes.
    let held = world.scheduler.acquire(world.work("queue.example", Priority::Job, 1)).await;
    let Ok(held) = held else {
        panic!("the first turn on a new site was refused");
    };
    let order = world.order("queue.example", "a", 1);
    let ran = tokio::time::timeout(
        Duration::from_millis(400),
        world.pipeline.fetch_sync(order),
    )
    .await;
    check(&mut failures, 2, "the fetch waited", ran.is_err(), true);
    tokio::time::sleep(Duration::from_millis(400)).await;
    drop(held);
    if let Err(left) = world.quiet().await {
        check(&mut failures, 2, "everything ended", left, String::new());
    }
    check(&mut failures, 2, "attempts for a caller that went", site.calls_of("queue.example"), 0);
    check(&mut failures, 2, "pages counted", world.comes_to("queue.example", 0).await, 0);
    let ended: Vec<Option<String>> =
        sqlx::query_scalar("SELECT outcome FROM requests WHERE domain = 'queue.example'")
            .fetch_all(world.store.pool())
            .await
            .unwrap();
    check(&mut failures, 2, "its request ended", ended, vec![Some("provider_error".to_owned())]);

    // Granted, and dropped before its attempt began.
    let grant = world.scheduler.acquire(world.work("drop.example", Priority::Sync, 10)).await;
    let Ok(grant) = grant else {
        panic!("the first turn on a new site was refused");
    };
    check(&mut failures, 3, "pages counted while granted", world.counted("drop.example").await, 1);
    drop(grant);
    check(&mut failures, 3, "pages counted once dropped", world.comes_to("drop.example", 0).await, 0);
    let asked_last: Vec<bool> = world
        .store
        .persona_domain_state()
        .list_for_domain("drop.example")
        .await
        .unwrap()
        .iter()
        .map(|state| state.last_request_at.is_some())
        .collect();
    check(&mut failures, 3, "a moment it last asked is left", asked_last.contains(&true), false);

    for (path, host) in [
        ("u", "unopened.example"),
        ("y", "busy.example"),
        ("c", "conflict.example"),
        ("s", "store.example"),
    ] {
        let mut order = world.order(host, path, 10);
        order.max_retries = Some(0);
        let report = world.fetched(order).await;
        println!(
            "{host}: {:?}, attempts in the site's eyes: {}",
            report.map(|report| (report.outcome, report.reason.clone(), report.attempts.len())),
            site.calls_of(host)
        );
        check(&mut failures, 4, host, world.comes_to(host, 0).await, 0);
    }

    world.pause("refused.example", Duration::ZERO).await;
    let report = world.fetched(world.order("refused.example", "a", 10)).await;
    check(
        &mut failures,
        5,
        "a paused site's refusal",
        report.and_then(|report| report.reason.clone()),
        Some("domain_paused".to_owned()),
    );
    check(&mut failures, 5, "attempts there", site.calls_of("refused.example"), 0);
    check(&mut failures, 5, "pages counted", world.counted("refused.example").await, 0);

    // The caller goes while the page is on its way.
    let order = world.order("under-way.example", "w", 10);
    let began = tokio::select! {
        ran = world.pipeline.fetch_sync(order) => {
            println!("under-way.example ended before it was left: {}", ran.is_ok());
            false
        }
        () = site.slow_began.notified() => true,
        () = tokio::time::sleep(Duration::from_secs(10)) => false,
    };
    check(&mut failures, 6, "the caller left while the page was on its way", began, true);
    if let Err(left) = world.quiet().await {
        check(&mut failures, 6, "everything ended", left, String::new());
    }
    check(&mut failures, 6, "pages counted", world.comes_to("under-way.example", 1).await, 1);
    let ended: Vec<Option<String>> =
        sqlx::query_scalar("SELECT outcome FROM requests WHERE domain = 'under-way.example'")
            .fetch_all(world.store.pool())
            .await
            .unwrap();
    check(&mut failures, 6, "the page was kept", ended, vec![Some("ok".to_owned())]);

    // --- Two thousand at once ------------------------------------------------

    for number in 0..HALF_OPEN {
        let host = format!("half{number}.example");
        let over = world.verdicts.breaker_rules(&host).pause + Duration::from_secs(60);
        world.pause(&host, over).await;
    }
    for number in 0..PAUSED {
        world
            .pause(&format!("paused{number}.example"), Duration::ZERO)
            .await;
    }
    let next = Arc::new(AtomicUsize::new(0));
    let began = std::time::Instant::now();
    let workers: Vec<_> = (0..WORKERS)
        .map(|_| {
            let world = Arc::clone(&world);
            let next = Arc::clone(&next);
            tokio::spawn(async move {
                loop {
                    let turn = next.fetch_add(1, Ordering::Relaxed);
                    if turn >= TURNS {
                        break;
                    }
                    world.turn(turn).await;
                }
            })
        })
        .collect();
    for worker in workers {
        worker.await.unwrap();
    }
    let quiet = world.quiet().await;
    println!("{TURNS} turns in {:?}", began.elapsed());
    for (what, count) in world.tallies.lock().unwrap().iter() {
        println!("  {what}: {count}");
    }
    println!("what the site made of the attempts: {:?}", site.fates.lock().unwrap());
    let unattempted = {
        let gone = site.gone.lock().unwrap();
        let attempted = site.attempted.lock().unwrap();
        gone.difference(&attempted).count()
    };
    let alone = site.finished_alone.load(Ordering::Relaxed);
    println!("hung up with no attempt: {unattempted}; pages that ended after their caller went: {alone}");
    if unattempted == 0 {
        println!("NOT MET 2: no hang-up of the two thousand came before an attempt");
    }
    if alone == 0 {
        println!("NOT MET 6: no hang-up of the two thousand came while a page was on its way");
    }
    check(&mut failures, 8, "everything ended", quiet.err(), None);
    for number in 0..PAUSED {
        let host = format!("paused{number}.example");
        check(&mut failures, 5, &format!("attempts on {host}"), site.calls_of(&host), 0);
    }
    check(&mut failures, 7, "rows that differ from what was asked", world.balanced(&days).await.len(), 0);

    // --- No trial is held ----------------------------------------------------

    let hosts = world.hosts.lock().unwrap().clone();
    let mut held = Vec::new();
    for host in &hosts {
        if world.trial_held(host).await {
            held.push(host.clone());
        }
    }
    check(&mut failures, 9, "sites whose trial is still held", held, Vec::new());
    let mut probed = 0;
    let mut refused = Vec::new();
    for number in 0..HALF_OPEN {
        let host = format!("half{number}.example");
        let breaker = world.store.domain_breakers().get(&host).await.unwrap();
        let half_open = breaker.is_some_and(|breaker| {
            breaker.state == BreakerState::Open
                && breaker.paused_until.is_some_and(|until| until <= world.clock.now())
        });
        if half_open {
            probed += 1;
            let report = world.fetched(world.order(&host, "a", 10)).await;
            let outcome = report.map(|report| (report.outcome, report.reason.clone()));
            if outcome != Some((Outcome::Ok, None)) {
                refused.push(format!("{host}: {outcome:?}"));
            }
        }
    }
    println!("sites still half-open after the turns, each asked once more: {probed}");
    check(&mut failures, 9, "half-open sites that did not let one through", refused, Vec::new());
    // A trial that was dropped, and one whose browser did not open: the next
    // request is the trial.
    for (path, host) in [("drop", "half-drop.example"), ("u", "half-unopened.example")] {
        let over = world.verdicts.breaker_rules(host).pause + Duration::from_secs(60);
        world.pause(host, over).await;
        if path == "drop" {
            let grant = world.scheduler.acquire(world.work(host, Priority::Sync, 10)).await;
            check(&mut failures, 9, "the trial was granted", grant.is_ok(), true);
            check(&mut failures, 9, "it is held while granted", world.trial_held(host).await, true);
            drop(grant);
        } else {
            let mut order = world.order(host, path, 10);
            order.max_retries = Some(0);
            world.fetched(order).await;
        }
        for _ in 0..100 {
            if !world.trial_held(host).await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        check(&mut failures, 9, &format!("{host}: trial held afterwards"), world.trial_held(host).await, false);
        let report = world.fetched(world.order(host, "a", 10)).await;
        check(
            &mut failures,
            9,
            &format!("{host}: the next request"),
            report.map(|report| (report.outcome, report.reason.clone())),
            Some((Outcome::Ok, None)),
        );
        check(
            &mut failures,
            9,
            &format!("{host}: breaker"),
            world.breaker_state(host).await,
            Some(BreakerState::Closed),
        );
    }

    // --- No persona is held --------------------------------------------------

    for (number, persona) in lab.personas.iter().enumerate() {
        let host = format!("free{number}.example");
        let work = Work {
            pin: Some(persona.id),
            ..world.work(&host, Priority::Sync, 10)
        };
        let granted = tokio::time::timeout(Duration::from_secs(5), world.scheduler.acquire(work)).await;
        check(
            &mut failures,
            8,
            &format!("persona {} takes a turn at once", persona.id),
            matches!(granted, Ok(Ok(_))),
            true,
        );
    }

    // --- No seat is held -----------------------------------------------------

    // The check can see a held seat: after a page that was read, nobody else
    // takes the site's one seat.
    let report = world.fetched(world.order("seat-read.example", "a", 1)).await;
    let reader = report.and_then(|report| report.attempts.first().and_then(|a| a.persona_id));
    let work = Work {
        exclude: reader.into_iter().collect(),
        ..world.work("seat-read.example", Priority::Job, 1)
    };
    let second = tokio::time::timeout(Duration::from_millis(1500), world.scheduler.acquire(work)).await;
    check(&mut failures, 10, "control: a second reader of a one-seat site waits", second.is_err(), true);
    drop(second);
    for number in 0..4 {
        for unopened_browser in [false, true] {
            let host = format!("seat{number}-{unopened_browser}.example");
            let first = if unopened_browser {
                let mut order = world.order(&host, "u", 1);
                order.max_retries = Some(0);
                let report = world.fetched(order).await;
                report.and_then(|report| report.attempts.first().and_then(|a| a.persona_id))
            } else {
                let work = world.work(&host, Priority::Job, 1);
                match tokio::time::timeout(Duration::from_secs(5), world.scheduler.acquire(work)).await {
                    Ok(Ok(grant)) => Some(grant.dispatch().persona),
                    _ => None,
                }
            };
            let work = Work {
                exclude: first.into_iter().collect(),
                ..world.work(&host, Priority::Job, 1)
            };
            let second = tokio::time::timeout(Duration::from_secs(5), world.scheduler.acquire(work)).await;
            check(
                &mut failures,
                10,
                &format!("{host}: another persona gets the one seat after a turn that asked nothing"),
                (first.is_some(), matches!(second, Ok(Ok(_)))),
                (true, true),
            );
        }
    }

    // --- The books once more -------------------------------------------------

    if let Err(left) = world.quiet().await {
        check(&mut failures, 8, "everything ended", left, String::new());
    }
    check(&mut failures, 7, "rows that differ at the very end", world.balanced(&days).await.len(), 0);
    check(&mut failures, 7, "attempts of a plain client", site.plain.load(Ordering::Relaxed), 0);
    let odd = world.odd.lock().unwrap().clone();
    for line in odd.iter().take(40) {
        println!("odd turn: {line}");
    }
    check(&mut failures, 8, "turns that ended in no ordinary way", odd.len(), 0);
    for persona in &lab.personas {
        let pages: u32 = site
            .asked
            .lock()
            .unwrap()
            .iter()
            .filter(|((id, _), _)| *id == persona.id)
            .map(|(_, pages)| pages)
            .sum();
        println!("persona {} was the reader of {pages} pages", persona.id);
    }
    println!("pages asked on d0.example: {}", site.asked_of("d0.example"));
    assert!(
        failures.is_empty(),
        "{} checks did not hold (seed {seed}):\n{}",
        failures.len(),
        failures.join("\n")
    );
}
