//! `kage job list`: the jobs of every API key at the command line (spec
//! §16.2, §16.6; F40).
//!
//! It works on the store alone and only reads, so it runs next to a server.
//! `GET /v1/jobs` shows a key its own jobs and nobody else's; this is the
//! operator's view. It names no page, no visitor and no webhook: what a job
//! is, whose, and how far it has come. A job is read in full through the
//! API, with a key that has the `admin` scope beside `jobs`.

use std::collections::HashMap;
use std::io::Write;

use anyhow::{Context, bail};
use chrono::{DateTime, Utc};
use kage_core::config::Config;
use kage_core::domain::{Job, JobState};
use kage_core::ids::ApiKeyId;
use kage_store::Store;
use kage_store::repo::JobCursor;
use serde_json::{Value, json};

use crate::migrate;
use crate::proxy_cmd::table;

/// What `kage job list` was asked for.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ListOptions {
    /// Only the jobs of this key.
    pub(crate) key: Option<ApiKeyId>,
    /// How many.
    pub(crate) limit: u32,
    /// The jobs after this place.
    pub(crate) cursor: Option<JobCursor>,
    /// One JSON document instead of a table.
    pub(crate) json: bool,
}

/// What a paused job waits for and until when.
fn paused(job: &Job) -> Option<(&str, Option<DateTime<Utc>>)> {
    (job.state == JobState::Paused).then(|| {
        (
            job.paused_reason.as_deref().unwrap_or("waiting"),
            job.paused_until,
        )
    })
}

fn document(job: &Job, key_name: Option<&str>) -> Value {
    json!({
        "id": job.id,
        "key_id": job.api_key_id,
        "key_name": key_name,
        "type": job.kind.as_str(),
        "origin": job.origin.as_str(),
        "state": job.state.as_str(),
        "items": {
            "total": job.items_total,
            "succeeded": job.items_succeeded,
            "failed": job.items_failed,
            "cancelled": job.items_cancelled,
            "pending": job.items_pending(),
        },
        "cancel_requested": job.cancel_requested,
        "paused": paused(job).map(|(reason, until)| json!({ "reason": reason, "until": until })),
        "error": job.error,
        "created_at": job.created_at,
        "started_at": job.started_at,
        "finished_at": job.finished_at,
        "deadline": job.deadline,
    })
}

fn time(at: Option<DateTime<Utc>>) -> String {
    at.map_or_else(
        || "-".to_owned(),
        |at| at.format("%Y-%m-%d %H:%M").to_string(),
    )
}

fn row(job: &Job, key_name: Option<&str>) -> Vec<String> {
    let over = job.items_total.saturating_sub(job.items_pending());
    vec![
        job.id.to_string(),
        key_name.unwrap_or("-").to_owned(),
        // Names are not unique, and `--key` takes the id.
        job.api_key_id.to_string(),
        job.kind.as_str().to_owned(),
        job.origin.as_str().to_owned(),
        job.state.as_str().to_owned(),
        format!("{over}/{}", job.items_total),
        job.items_failed.to_string(),
        time(Some(job.created_at)),
        time(job.finished_at),
        paused(job).map_or_else(
            || "-".to_owned(),
            |(reason, until)| match until {
                Some(until) => format!("{reason} until {}", time(Some(until))),
                None => reason.to_owned(),
            },
        ),
    ]
}

/// `kage job list`.
pub(crate) async fn list(
    config: &Config,
    options: &ListOptions,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    let store = migrate::connect(config).await?;
    let result = list_in(&store, options, out).await;
    store.close().await;
    result
}

async fn list_in(store: &Store, options: &ListOptions, out: &mut impl Write) -> anyhow::Result<()> {
    let status = store
        .migration_status()
        .await
        .context("cannot read the migration state")?;
    migrate::ensure_clean(&status)?;
    let names: HashMap<ApiKeyId, String> = store
        .api_keys()
        .list()
        .await
        .context("cannot read the keys")?
        .into_iter()
        .map(|key| (key.id, key.name))
        .collect();
    // One more than asked for says whether there are more.
    let (jobs, limit) = (store.jobs(), options.limit);
    let listed = if let Some(key) = options.key {
        if !names.contains_key(&key) {
            bail!("there is no API key {key}");
        }
        jobs.list_of_key(key, options.cursor, limit + 1).await
    } else {
        jobs.list_of_all_keys(options.cursor, limit + 1).await
    };
    let mut listed = listed.context("cannot read the jobs")?;
    let more = listed.len() > usize::try_from(limit)?;
    listed.truncate(usize::try_from(limit)?);
    let next = listed.last().filter(|_| more).map(JobCursor::of);

    let name = |job: &Job| names.get(&job.api_key_id).map(String::as_str);
    if options.json {
        let documents: Vec<Value> = listed.iter().map(|job| document(job, name(job))).collect();
        serde_json::to_writer_pretty(
            &mut *out,
            &json!({ "jobs": documents, "next_cursor": next.map(|next| next.to_string()) }),
        )?;
        writeln!(out)?;
        return Ok(());
    }
    if listed.is_empty() {
        writeln!(out, "no jobs")?;
        return Ok(());
    }
    let rows: Vec<Vec<String>> = listed.iter().map(|job| row(job, name(job))).collect();
    table(
        out,
        &[
            "ID",
            "KEY",
            "KEY ID",
            "TYPE",
            "ORIGIN",
            "STATE",
            "ITEMS",
            "FAILED",
            "CREATED",
            "FINISHED",
            "WAITS FOR",
        ],
        &rows,
    )?;
    if let Some(next) = next {
        writeln!(out)?;
        writeln!(out, "there are older jobs: add --cursor {next}")?;
    }
    Ok(())
}
