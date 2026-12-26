//! What a result keeps of the visit that got its page, besides the page
//! (spec §16.5, follow-up F36): the pacing that applied to the request,
//! what the persona did on the page, the browser's log when the request
//! asked for it, and the events a capture fired in the page.
//!
//! It is built once, when a fetch ends, and stored with the result, so
//! that the answer of the fetch, `GET /v1/results/{id}` and an answer from
//! the response cache say the same.

use std::time::Duration;

use kage_browser::contract::{ConsentReport, ConsoleCapture, PageResult, ScrollEnd};
use kage_core::domain::{
    BehaviorDone, CaptureNote, ConsentDone, ConsoleEntry, MissingPart, PacingApplied, SavedFile,
    Visit,
};
use kage_core::outcome::Outcome;

use super::PacingReport;
use crate::executor::{AttemptOutput, BehaviorApplied};

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// The pacing that applied to a request, and how long it waited, as a
/// result keeps it.
pub(super) fn pacing(report: &PacingReport) -> PacingApplied {
    PacingApplied {
        applied: report.applied.clone(),
        request_ignored: report.request_ignored,
        waited_ms: millis(report.waited),
    }
}

/// Why the scrolling of a page ended, as a result says it. Kage gives
/// every page a patience, so the time to reach the page (`budget`) never
/// ends it.
const fn scroll_end(end: ScrollEnd) -> Option<&'static str> {
    match end {
        ScrollEnd::Depth => Some("depth"),
        ScrollEnd::Patience => Some("patience"),
        ScrollEnd::Page => Some("page"),
        ScrollEnd::Budget => None,
    }
}

/// What the persona was asked to do on a page and what the browser says
/// it did.
fn behavior(applied: &BehaviorApplied, page: Option<&PageResult>) -> BehaviorDone {
    let done = page.and_then(|page| page.behavior.as_ref());
    BehaviorDone {
        from_request: applied.from_request,
        request_ignored: applied.request_ignored,
        // No scrolling is a depth of 0, as a request asks for it.
        scroll_depth: Some(applied.scroll_depth.unwrap_or(0.0)),
        scroll_reached: done.and_then(|done| done.scroll_reached),
        scroll_ended_by: done
            .and_then(|done| done.scroll_ended_by)
            .and_then(scroll_end)
            .map(str::to_owned),
        // What the page was given; a browser that reports it says the same.
        patience_ms: applied.patience.map(millis),
        // What the sidecar says it dwelt; else what it was asked for.
        dwell_ms: done
            .map(|done| done.dwell_ms)
            .or_else(|| applied.dwell.map(millis)),
        moves: done.map(|done| done.moves),
        notches: done.map(|done| done.notches),
        consent: done.and_then(|done| done.consent.as_ref()).map(consent),
    }
}

/// A platform's name as a result keeps it: an id of the shape
/// `consent-dialogs.yaml` allows, else `other`, so that a sidecar cannot
/// put text of its own into a result (F89).
fn platform_kept(name: &str) -> String {
    let mut chars = name.chars();
    let shaped = chars
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && name.len() <= 40
        && chars.all(|char| {
            char.is_ascii_lowercase() || char.is_ascii_digit() || char == '_' || char == '-'
        });
    if shaped { name } else { "other" }.to_owned()
}

/// What the persona saw of a consent dialog and answered (F89), as a
/// result keeps it.
fn consent(report: &ConsentReport) -> ConsentDone {
    ConsentDone {
        outcome: report.outcome.as_str().to_owned(),
        platform: report.platform.as_deref().map(platform_kept),
        asked: report.asked.as_str().to_owned(),
        answered: report.answered.map(|answer| answer.as_str().to_owned()),
        layer: report.layer.and_then(|layer| u8::try_from(layer).ok()),
    }
}

/// What is kept of the last attempt of a fetch that ended with `outcome`.
/// `console_asked` says whether the request asked for the browser's log.
pub(super) fn of(
    pacing: PacingApplied,
    outcome: Outcome,
    last: Option<&AttemptOutput>,
    console_asked: bool,
) -> Visit {
    let page = last.and_then(|last| last.page.as_deref());
    // Nothing read from a hop the guard refused is kept (spec §19).
    let readable = outcome != Outcome::SsrfDenied;
    Visit {
        pacing: Some(pacing),
        behavior: last
            .and_then(|last| last.behavior.as_ref())
            .map(|applied| behavior(applied, page)),
        console: page.filter(|_| console_asked && readable).map(console),
        side_effects: page.map_or_else(Vec::new, side_effects),
        download: page
            .filter(|_| readable)
            .and_then(|page| page.download.as_ref())
            .map(|file| SavedFile::named(file.file_name.as_deref())),
        missing: page.filter(|_| readable).map_or_else(Vec::new, missing),
        capture_notes: page
            .filter(|_| readable)
            .map_or_else(Vec::new, capture_notes),
        retry_at: None,
    }
}

/// What a result keeps of the browser's log of a page.
fn console(page: &PageResult) -> Vec<ConsoleEntry> {
    Visit::console_of(page.console.iter().map(|entry| {
        ConsoleEntry::bounded(
            entry.level.as_str(),
            &entry.source,
            &entry.text,
            entry.url.as_deref(),
        )
    }))
}

/// The browser's log of a page a flow's step captured; `None` where the
/// sidecar says that the step did not ask for it.
pub(super) fn asked_console(page: &PageResult) -> Option<Vec<ConsoleEntry>> {
    (page.console_capture != ConsoleCapture::NotRequested).then(|| console(page))
}

/// The events the captures of a page fired in it.
pub(super) fn side_effects(page: &PageResult) -> Vec<String> {
    page.side_effects
        .iter()
        .map(|effect| effect.as_str().to_owned())
        .collect()
}

/// What the sidecar says the page lacks of what it was asked for.
pub(super) fn missing(page: &PageResult) -> Vec<MissingPart> {
    page.missing
        .iter()
        .map(|part| MissingPart {
            what: part.what.as_str().to_owned(),
            reason: part.reason.as_str().to_owned(),
        })
        .collect()
}

/// What the sidecar says of a page's screenshot and PDF.
pub(super) fn capture_notes(page: &PageResult) -> Vec<CaptureNote> {
    page.capture_notes
        .iter()
        .map(|note| CaptureNote {
            capture: note.capture.as_str().to_owned(),
            kind: note.kind.as_str().to_owned(),
            message: note.message.clone(),
        })
        .collect()
}

/// What an answer from the response cache keeps: the page is the one a
/// visit at `cached_at` got, so what the persona did there, the browser's
/// log and what a capture fired are that visit's; the pacing is the
/// request's own, which waited for nobody.
pub(super) fn of_cached(stored: Visit, pacing: PacingApplied) -> Visit {
    Visit {
        pacing: Some(pacing),
        ..stored
    }
}

#[cfg(test)]
mod tests {
    use super::platform_kept;

    #[test]
    fn a_platform_is_kept_only_in_the_shape_of_an_id() {
        for name in ["onetrust", "text", "my_cmp-2"] {
            assert_eq!(platform_kept(name), name);
        }
        for name in ["", "OneTrust", "<b>x</b>", "-a", &"a".repeat(41)] {
            assert_eq!(platform_kept(name), "other", "{name}");
        }
    }
}
