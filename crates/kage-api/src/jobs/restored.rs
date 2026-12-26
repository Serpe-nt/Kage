//! The flows a restored backup holds open (ADR 0026): what they did after
//! the backup was taken is not in it, so one that can act is ended and not
//! begun again.

use std::time::Duration;

use jiff::Timestamp;
use kage_core::domain::{FetchRecord, Job, JobItemState, Visit};
use kage_core::ids::{RequestId, ResultId};
use kage_core::outcome::Outcome;
use kage_store::repo::Lease;
use kage_store::{Store, StoreError};
use uuid::Uuid;

use super::request::{JobRequest, stored_request};
use super::webhook;

/// Why a flow of a restored backup ended: it may have acted since the backup
/// was taken, or not.
pub const BACKUP_RESTORED: &str = "backup_restored";

/// How long a job is kept from a server that starts while it is ended, where
/// this process dies on the way.
const HOLD: Duration = Duration::from_secs(60);

/// Whether what is left of a job is a flow that can act and has not come to
/// its end: one whose result is stored is over, and is not run again. One
/// whose end by this command was cut has its reason already, and is ended for
/// good (F592).
async fn may_act_again(store: &Store, job: &Job) -> Result<bool, StoreError> {
    let Ok(JobRequest::Flow(flow)) = stored_request(&job.spec) else {
        return Ok(false);
    };
    if !flow.acts() {
        return Ok(false);
    }
    if job.error.as_deref() == Some(BACKUP_RESTORED) {
        return Ok(true);
    }
    let open = store.job_items().open(job.id).await?;
    let Some(request) = open.iter().find_map(|item| item.request_id) else {
        return Ok(!open.is_empty());
    };
    let result = store.results().get_by_request(request).await?;
    Ok(result.is_none_or(|result| is_ours(&result)))
}

/// Whether a request was ended by this command.
fn is_ours(result: &FetchRecord) -> bool {
    result.reason.as_deref() == Some(BACKUP_RESTORED)
}

/// Ends every open flow whose script can act with [`BACKUP_RESTORED`], and
/// tells its webhook; with `dry_run` nothing is written. Flows that only
/// read, and every other job, are left as they are. To be run while no server
/// works on the store: it takes each job from whoever the backup says holds
/// it.
///
/// Returns the flows, and what the store failed with, if it did: those it
/// returns are ended all the same, and another run ends the rest (F592).
pub async fn end_flows_that_act(
    store: &Store,
    now: Timestamp,
    dry_run: bool,
) -> (Vec<Job>, Result<(), StoreError>) {
    let mut ended = Vec::new();
    let done = end_each(store, crate::stored(now), dry_run, &mut ended).await;
    (ended, done)
}

/// Does what [`end_flows_that_act`] says, and puts each flow in `ended` once
/// it is.
async fn end_each(
    store: &Store,
    now: Timestamp,
    dry_run: bool,
    ended: &mut Vec<Job>,
) -> Result<(), StoreError> {
    for job in store.jobs().open_flows().await? {
        if !may_act_again(store, &job).await? {
            continue;
        }
        if !dry_run {
            end(store, &job, now).await?;
        }
        ended.push(job);
    }
    Ok(())
}

/// Ends one flow: its request, its items, the job. Where this is cut on the
/// way, the next run ends the flow with the same reason; so does the server
/// once the items are written, and by its request's result before that.
async fn end(store: &Store, job: &Job, now: Timestamp) -> Result<(), StoreError> {
    let lease = Lease::new(job.id, Uuid::now_v7());
    store.jobs().take(lease, now, now + HOLD).await?;
    let mut items = store.job_items().open(job.id).await?;
    let mut request = items.iter().find_map(|item| item.request_id);
    if let Some(id) = request {
        if store.requests().get(id).await?.is_some() {
            let results = store.results();
            if results.get_by_request(id).await?.is_none() {
                results.insert_under(&record(id, now), lease).await?;
            }
        } else {
            // Its id was written down, and the request never was.
            request = None;
        }
    }
    let last = items.len().saturating_sub(1);
    for (index, item) in items.iter_mut().enumerate() {
        item.state = JobItemState::Failed;
        item.outcome = None;
        item.error = Some(BACKUP_RESTORED.to_owned());
        item.not_before = None;
        item.finished_at = Some(now);
        // As of any flow: the last item is the flow's own request.
        item.request_id = request.filter(|_| index == last);
    }
    let error = Some(BACKUP_RESTORED);
    // The reason goes with the items: once none is open, it is all that tells
    // this flow from one that came to its end.
    let job = store.job_items().finish_all(lease, &items, error).await?;
    let state = job.final_state();
    store
        .jobs()
        .finish_and_tell(lease, state, error, now, |ended| {
            webhook::delivery(ended, None, webhook::end_event(ended), now)
        })
        .await?;
    Ok(())
}

/// The result of a request that was not carried on.
fn record(request_id: RequestId, now: Timestamp) -> FetchRecord {
    FetchRecord {
        id: ResultId::new(),
        request_id,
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
        reason: Some(BACKUP_RESTORED.to_owned()),
        visit: Visit::default(),
        reading: None,
        created_at: now,
    }
}
