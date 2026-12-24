//! The flows a restored backup holds open (ADR 0026): what they did after
//! the backup was taken is not in it, so one that can act is ended and not
//! begun again.

use std::time::Duration;

use chrono::{DateTime, Utc};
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
/// its end: one whose result is stored is over, and is not run again.
async fn may_act_again(store: &Store, job: &Job) -> Result<bool, StoreError> {
    let Ok(JobRequest::Flow(flow)) = stored_request(&job.spec) else {
        return Ok(false);
    };
    if !flow.acts() {
        return Ok(false);
    }
    let open = store.job_items().open(job.id).await?;
    let Some(request) = open.iter().find_map(|item| item.request_id) else {
        return Ok(!open.is_empty());
    };
    Ok(store.results().get_by_request(request).await?.is_none())
}

/// Ends every open flow whose script can act with [`BACKUP_RESTORED`], and
/// tells its webhook; with `dry_run` nothing is written. Flows that only
/// read, and every other job, are left as they are. Returns the flows. To be
/// run while no server works on the store: it takes each job from whoever
/// the backup says holds it.
///
/// # Errors
///
/// Fails when the store fails. What was ended until then stays so, and
/// another run ends the rest.
pub async fn end_flows_that_act(
    store: &Store,
    now: DateTime<Utc>,
    dry_run: bool,
) -> Result<Vec<Job>, StoreError> {
    let now = crate::stored(now);
    let mut ended = Vec::new();
    for job in store.jobs().open_flows().await? {
        if !may_act_again(store, &job).await? {
            continue;
        }
        if !dry_run {
            end(store, &job, now).await?;
        }
        ended.push(job);
    }
    Ok(ended)
}

/// Ends one flow: its request, its items, the job. Where this is cut on the
/// way, the next run ends the flow, or the server does by its request's
/// result.
async fn end(store: &Store, job: &Job, now: DateTime<Utc>) -> Result<(), StoreError> {
    let lease = Lease::new(job.id, Uuid::now_v7());
    store.jobs().take(lease, now, now + HOLD).await?;
    let mut items = store.job_items().open(job.id).await?;
    let mut request = items.iter().find_map(|item| item.request_id);
    if let Some(id) = request {
        if store.requests().get(id).await?.is_some() {
            let results = store.results();
            results.insert_under(&record(id, now), lease).await?;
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
    let job = store.job_items().finish_all(lease, &items, None).await?;
    let (state, error) = (job.final_state(), Some(BACKUP_RESTORED));
    store
        .jobs()
        .finish_and_tell(lease, state, error, now, |ended| {
            webhook::delivery(ended, None, webhook::end_event(ended), now)
        })
        .await?;
    Ok(())
}

/// The result of a request that was not carried on.
fn record(request_id: RequestId, now: DateTime<Utc>) -> FetchRecord {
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
        robots: None,
        cached: false,
        cached_at: None,
        reason: Some(BACKUP_RESTORED.to_owned()),
        visit: Visit::default(),
        reading: None,
        created_at: now,
    }
}
