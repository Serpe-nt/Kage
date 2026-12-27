//! The SSRF guard on the browser path (spec §19): a check of the redirect
//! chain after the navigation.
//!
//! On the http path Kage follows redirects itself and checks every hop
//! before it is requested. A browser follows redirects by itself, and
//! intercepting its requests to check them first would add an automation
//! fingerprint (and, with this driver, switch the HTTP cache off). So the
//! browser path is guarded in two other ways:
//!
//! - the engines launch with a bypass list that sends loopback through the
//!   proxy too, so nothing a page or a redirect names can reach the
//!   sidecar's own network: every request leaves at the proxy's exit;
//! - when the navigation is over, [`check_chain`] runs every URL the
//!   browser asked for through the same functions that guard the http path
//!   ([`kage_core::ssrf`]). A refused hop makes the attempt `ssrf_denied`,
//!   and [`drop_captures`] removes what the navigation captured, so nothing
//!   read from a refused address travels any further.
//!
//! A flow is guarded the same way: every page one of its steps captured
//! and the page it ended on go through [`check_capture`], which is
//! [`check_chain`] for a page that names the address it had when it was
//! read instead of an address that was asked for.
//!
//! The check here is by URL: scheme, credentials, port, host name, literal
//! address. A server's redirect may only send the browser to `http` or
//! `https`: a `Location` with any other scheme, a local one included, is a
//! refused hop (F167). The proxy resolves host names, as on the http path,
//! so no resolved address is known here; under `security.resolve_on_host`
//! the attempt executor resolves every hop [`chain_hops`],
//! [`capture_hops`] and [`document_hops`] list with the http path's own address check
//! (`kage_http::check_target_addresses`, F57), and the forwarder has
//! refused such a name before any request to it left.

use kage_core::ssrf::{RedirectChain, SsrfDenial, SsrfPolicy, check_url};
use url::Url;

use crate::contract::{ChallengeSignals, PageResult};

/// Schemes a browser shows without asking the network: a document that
/// navigated itself there has not been anywhere.
const LOCAL_SCHEMES: [&str; 5] = ["about", "data", "blob", "javascript", "chrome-error"];

/// A hop of a browser navigation that the guard refuses.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("hop {hop} of the navigation, {url:?}, is refused: {reason}")]
pub struct DeniedHop {
    /// Which URL of the chain it was: 0 for the URL that was asked for.
    pub hop: usize,
    /// The refused URL.
    pub url: String,
    /// Why it is refused.
    pub reason: SsrfDenial,
}

impl DeniedHop {
    /// The evidence string for the block report of the `ssrf_denied` result,
    /// in the form the http path writes.
    pub fn evidence(&self) -> String {
        format!("redirect:{}:{} ({})", self.hop, self.url, self.reason)
    }
}

/// Whether two URLs name the same document: equal but for the fragment and
/// the one trailing dot of the host, which is the name's own (F104, F181):
/// the chain keeps a hop's host in its normal form, and the browser may
/// report the address with the dot.
fn same_document(a: &Url, b: &Url) -> bool {
    let normal = |url: &Url| {
        let url = kage_core::urlnorm::normal_url(url).unwrap_or_else(|_| url.clone());
        url.as_str().split('#').next().map(str::to_owned)
    };
    normal(a) == normal(b)
}

/// Checks every URL of a browser navigation against the SSRF guard: the URL
/// that was asked for, the target of every redirect, the URL of the
/// captured document when a script moved the page on afterwards, and every
/// document the tab went through in between ([`document_hops`]).
///
/// # Errors
///
/// The first refused hop.
pub fn check_chain(
    result: &PageResult,
    policy: &SsrfPolicy,
    max_redirects: usize,
) -> Result<(), DeniedHop> {
    check_from(&result.url, result, policy, max_redirects)
}

/// Whether a URL is a document a browser shows without asking the network.
fn is_local(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| LOCAL_SCHEMES.contains(&url.scheme()))
}

/// Checks a page a flow captured against the SSRF guard: like
/// [`check_chain`], but `url` is the address the page had when it was read,
/// not one that was asked for. That is a local document when nothing has
/// loaded: a `goto` that did not arrive leaves `about:blank` or the
/// browser's own error page, and such a page has not been anywhere. After a
/// `goto` the site answered with no page (a `204`, a `205`, a `304` the
/// browser kept no page for) `url` is that `goto`'s address, since the tab
/// still shows the page before (review of #106). The check starts where the
/// page's way began, at the first address that redirected, so that a flow may follow as many
/// redirects as a fetch (F570), and `url` is judged for itself where the way
/// does not name it.
///
/// # Errors
///
/// The first refused hop.
pub fn check_capture(
    result: &PageResult,
    policy: &SsrfPolicy,
    max_redirects: usize,
) -> Result<(), DeniedHop> {
    let Some(start) = capture_start(result) else {
        // What it shows is local, but the tab may have been elsewhere.
        return check_documents(result, policy, 0);
    };
    check_from(start, result, policy, max_redirects)?;
    if is_local(&result.url) {
        return Ok(());
    }
    // Where the page moved on as it was read, no hop names this address.
    let denied = |reason| DeniedHop {
        hop: capture_hops(result).len(),
        url: result.url.clone(),
        reason,
    };
    let url =
        Url::parse(&result.url).map_err(|_| denied(SsrfDenial::InvalidUrl(result.url.clone())))?;
    check_url(&url, policy).map(|_| ()).map_err(denied)
}

/// Where the way to a page a flow captured began: at the address that
/// answered with the first redirect, or at the page's own address where
/// there was none; the first of the page's addresses that is not local.
/// `None` where every one is.
fn capture_start(result: &PageResult) -> Option<&str> {
    let redirects = result.redirects.iter();
    let asked = redirects.clone().map(|redirect| redirect.url.as_str());
    asked
        .take(1)
        .chain(std::iter::once(result.url.as_str()))
        .chain(redirects.flat_map(|redirect| {
            std::iter::once(redirect.url.as_str()).chain(redirect.location.as_deref())
        }))
        .chain(std::iter::once(result.final_url.as_str()))
        .find(|url| !is_local(url))
}

/// The check of a page's chain, begun at `start`.
fn check_from(
    start: &str,
    result: &PageResult,
    policy: &SsrfPolicy,
    max_redirects: usize,
) -> Result<(), DeniedHop> {
    let first = Url::parse(start).map_err(|_| DeniedHop {
        hop: 0,
        url: start.to_owned(),
        reason: SsrfDenial::InvalidUrl(start.to_owned()),
    })?;
    let mut chain =
        RedirectChain::start(&first, policy, max_redirects).map_err(|reason| DeniedHop {
            hop: 0,
            url: start.to_owned(),
            reason,
        })?;
    let mut hop = 0;
    // `location`: the target is where a server's redirect sent the browser.
    let mut step = |target: &str, location: bool| -> Result<(), DeniedHop> {
        let Ok(next) = chain.current().join(target.trim()) else {
            return Err(DeniedHop {
                hop: hop + 1,
                url: target.to_owned(),
                reason: SsrfDenial::InvalidUrl(target.to_owned()),
            });
        };
        // A local document is not a network address, and the URL the chain
        // already points at is not a new hop. A server's redirect is one
        // wherever it points: to a local scheme, which the guard refuses,
        // since a redirect may only send a browser to `http` or `https`
        // (F167), and back to its own address, which the browser asks again.
        let known = LOCAL_SCHEMES.contains(&next.scheme()) || same_document(chain.current(), &next);
        if !location && known {
            return Ok(());
        }
        hop += 1;
        chain
            .follow(next.as_str())
            .map(|_| ())
            .map_err(|refused| DeniedHop {
                hop,
                url: next.to_string(),
                reason: refused.reason,
            })
    };
    for redirect in &result.redirects {
        step(&redirect.url, false)?;
        if let Some(location) = &redirect.location {
            step(location, true)?;
        }
    }
    // Where no redirect led to the address the page had at last, a script
    // moved it there, or the tab still shows the page before: a hop to be
    // judged, and no redirect that counts against the limit (F570).
    let mut last = chain.current().clone();
    let denied = |hop: usize, url: String, reason: SsrfDenial| DeniedHop { hop, url, reason };
    let shown = last.join(result.final_url.trim()).map_err(|_| {
        let url = result.final_url.clone();
        denied(hop + 1, url.clone(), SsrfDenial::InvalidUrl(url))
    })?;
    if !LOCAL_SCHEMES.contains(&shown.scheme()) && !same_document(&last, &shown) {
        hop += 1;
        check_url(&shown, policy).map_err(|reason| denied(hop, shown.to_string(), reason))?;
        last = shown;
    }
    if refused_unparsed_location(result) {
        // Where the redirect pointed is unknown: the hop is named by the
        // address that answered with it, the last the browser reached.
        return Err(DeniedHop {
            hop: hop + 1,
            url: last.to_string(),
            reason: SsrfDenial::InvalidUrl(UNSAID_LOCATION.to_owned()),
        });
    }
    check_documents(result, policy, hop + 1)?;
    if gave_up_on_redirects(result) {
        return Err(denied(
            hop,
            last.to_string(),
            SsrfDenial::TooManyRedirects(max_redirects),
        ));
    }
    Ok(())
}

/// Checks the documents a page's tab went through ([`document_hops`]),
/// whatever came of them: each was asked for. `hop` numbers one that is no
/// address: the browser went there, and nobody can say where that is.
fn check_documents(result: &PageResult, policy: &SsrfPolicy, hop: usize) -> Result<(), DeniedHop> {
    let mut listed = result.documents.iter();
    if let Some(unread) = listed.find(|url| Url::parse(url).is_err()) {
        return Err(DeniedHop {
            hop,
            // The page whose tab it was: what is listed names nothing.
            url: result.url.clone(),
            reason: SsrfDenial::InvalidUrl(unread.clone()),
        });
    }
    for (hop, url) in document_hops(result) {
        check_url(&url, policy).map_err(|reason| DeniedHop {
            hop,
            url: url.to_string(),
            reason,
        })?;
    }
    Ok(())
}

/// Chrome's name for a navigation it broke off because a server's
/// redirect pointed at no URL it could parse (QA round four's guard-02).
const INVALID_REDIRECT: &str = "ERR_INVALID_REDIRECT";

/// What stands for the `Location` of such a redirect, which Chrome does
/// not say.
const UNSAID_LOCATION: &str = "the redirect's Location, which the browser did not say";

/// Whether the browser broke the navigation off at a redirect whose
/// `Location` does not parse, and said so only by its error (F242). Chrome
/// refuses such a redirect by itself before its debugger hears the answer,
/// so the capture names no hop for it (`net::ERR_INVALID_REDIRECT`);
/// Firefox names the redirect and where it pointed, which the chain check
/// refuses as no valid URL, and the http path refuses the hop the same
/// way. A redirect may only send the browser to an `http` or `https` URL:
/// one that names none is a refused hop, `ssrf_denied` at every level and
/// in both engines.
fn refused_unparsed_location(result: &PageResult) -> bool {
    result
        .error
        .as_ref()
        .and_then(|error| error.net_error.as_deref())
        == Some(INVALID_REDIRECT)
}

/// The names Chrome and Firefox give a navigation whose redirects they
/// followed no further, at their own limit of about twenty.
const REDIRECT_LOOPS: [&str; 2] = ["ERR_TOO_MANY_REDIRECTS", "NS_ERROR_REDIRECT_LOOP"];

/// Whether the browser itself followed a chain no further. Such a chain is
/// too long also where `http.max_redirects` would allow what is listed of it.
fn gave_up_on_redirects(result: &PageResult) -> bool {
    let error = result.error.as_ref();
    error
        .and_then(|error| error.net_error.as_deref())
        .is_some_and(|name| REDIRECT_LOOPS.contains(&name))
}

/// The network addresses of a navigation's chain with the number of each
/// hop, in the order [`check_chain`] judges them: the URL that was asked
/// for (hop 0), the redirects and where they pointed, and the captured
/// document's address. A local document and the address the chain already
/// points at are no hop, but where a redirect led there. Under `security.resolve_on_host` the attempt
/// executor resolves each of them after the fact with the http path's
/// address check (F57).
pub fn chain_hops(result: &PageResult) -> Vec<(usize, Url)> {
    hops_from(&result.url, result)
}

/// [`chain_hops`] for a page a flow captured, begun where [`check_capture`]
/// begins.
pub fn capture_hops(result: &PageResult) -> Vec<(usize, Url)> {
    capture_start(result).map_or_else(Vec::new, |start| hops_from(start, result))
}

/// The hops of a page's chain begun at `start`, numbered as [`check_from`]
/// numbers them. What cannot be joined ends the list: the URL check
/// refuses it.
fn hops_from(start: &str, result: &PageResult) -> Vec<(usize, Url)> {
    let Ok(first) = Url::parse(start) else {
        return Vec::new();
    };
    let targets = result
        .redirects
        .iter()
        .flat_map(|redirect| {
            let location = redirect.location.as_deref().map(|target| (target, true));
            std::iter::once((redirect.url.as_str(), false)).chain(location)
        })
        .chain(std::iter::once((result.final_url.as_str(), false)));
    let mut hops = vec![(0, first)];
    for (target, location) in targets {
        let Some((_, current)) = hops.last() else {
            break;
        };
        let Ok(next) = current.join(target.trim()) else {
            break;
        };
        let known = !location && same_document(current, &next);
        if LOCAL_SCHEMES.contains(&next.scheme()) || known {
            continue;
        }
        hops.push((hops.len(), next));
    }
    hops
}

/// The documents a page's tab asked for (`documents`), and the address the
/// page had when it was read (`url`), that are no hop of the page's chain,
/// numbered after those: a page a script sent the tab through may be none
/// of them. They are checked one by one and are no redirects, so that none
/// counts against their limit. Only web addresses: a local document asked
/// the network for nothing, and neither did a link to an app (`tel:`, `whatsapp:`), which
/// Chrome announces and then hands on or drops; a server's redirect to
/// another scheme is refused as a hop of the chain. One that is no address
/// is refused by the check itself. Under `security.resolve_on_host` the
/// attempt executor resolves them as it does the chain's.
pub fn document_hops(result: &PageResult) -> Vec<(usize, Url)> {
    let mut hops = capture_hops(result);
    let chain = hops.len();
    let listed = result.documents.iter().chain(std::iter::once(&result.url));
    for url in listed.filter_map(|url| Url::parse(url).ok()) {
        let known = hops.iter().any(|(_, hop)| same_document(hop, &url));
        if !known && is_web(&url) {
            hops.push((hops.len(), url));
        }
    }
    hops.split_off(chain)
}

/// The address a page's tab was sent to and that never answered
/// (`unanswered_url`), numbered after the hops of the page's chain, which
/// it is no part of. Only a web address: one of another scheme names no
/// site. Under `security.resolve_on_host` the attempt executor resolves it
/// as it does the chain's.
pub fn unanswered_hop(result: &PageResult) -> Option<(usize, Url)> {
    let url = Url::parse(result.unanswered_url.as_deref()?).ok()?;
    is_web(&url).then(|| (capture_hops(result).len(), url))
}

/// Whether a URL is one a site can be asked for.
fn is_web(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

/// The addresses a page's tab asked for and that never answered, besides
/// the one that was asked for, each once: the documents the sidecar heard
/// no answer to (`documents_unanswered`), the one
/// under way at the capture (`unanswered_url`), and the address of a page
/// the browser could not load, which failed with no status. An address a
/// document of the list was answered at is none of them. Nothing was read
/// there: only what is known already speaks of it (spec §14, F53), and a
/// name of its that does not resolve is a site that does not answer. The
/// guard judges it like any other.
pub fn unanswered_addresses(result: &PageResult) -> Vec<Url> {
    let silent_at = |at: usize| {
        let mut places = result.documents_unanswered.iter();
        places.any(|place| usize::try_from(*place).is_ok_and(|place| place == at))
    };
    let mut answered = Url::parse(&result.url).ok().into_iter().collect::<Vec<_>>();
    let mut silent = Vec::new();
    for (at, url) in result.documents.iter().enumerate() {
        if let Ok(url) = Url::parse(url) {
            if silent_at(at) {
                &mut silent
            } else {
                &mut answered
            }
            .push(url);
        }
    }
    silent.extend(unanswered_hop(result).map(|(_, url)| url));
    if result.error.is_some() && result.status.is_none() {
        silent.extend(Url::parse(&result.final_url));
    }
    let mut addresses: Vec<Url> = Vec::new();
    for url in silent.into_iter().filter(is_web) {
        let mut known = answered.iter().chain(&addresses);
        if !known.any(|known| same_document(known, &url)) {
            addresses.push(url);
        }
    }
    addresses
}

/// Checks the address a page's tab was sent to and that never answered
/// ([`unanswered_hop`]) against the SSRF guard by its URL: what came of it
/// must not be booked to a host the guard refuses.
///
/// # Errors
///
/// The refused address.
pub fn check_unanswered(result: &PageResult, policy: &SsrfPolicy) -> Result<(), DeniedHop> {
    let Some((hop, url)) = unanswered_hop(result) else {
        return Ok(());
    };
    check_url(&url, policy)
        .map(|_| ())
        .map_err(|reason| DeniedHop {
            hop,
            url: url.to_string(),
            reason,
        })
}

/// Removes everything a navigation captured, and keeps what describes it:
/// the URLs, the status, the redirect chain, the timing, the error and what
/// Kage itself did there (`behavior`, `side_effects`). Used when a hop was
/// refused: the result is kept for the record, its content is not. The links
/// and the bot-protection signals are content too: they name the hosts of
/// the page's scripts and frames (`kage fetch --json` printed those of a
/// refused page).
pub fn drop_captures(result: &mut PageResult) {
    result.headers.clear();
    result.title = None;
    result.dom_html = None;
    result.dom_truncated = false;
    result.raw_body = None;
    result.xhr.clear();
    result.xhr_dropped = 0;
    result.console.clear();
    result.screenshot = None;
    result.pdf = None;
    result.capture_notes.clear();
    result.links = None;
    result.links_truncated = false;
    result.download = None;
    result.missing.clear();
    result.challenge = ChallengeSignals {
        vendors: Vec::new(),
        script_hosts: Vec::new(),
        iframe_hosts: Vec::new(),
        interstitial: false,
        marker: None,
        resolved: None,
        waited_ms: 0,
    };
}

#[cfg(test)]
mod tests {
    use kage_core::ssrf::{DEFAULT_MAX_REDIRECTS, DeniedRange, SsrfDenial, SsrfPolicy};

    use super::{
        DeniedHop, check_capture, check_chain, check_unanswered, document_hops, drop_captures,
        unanswered_addresses,
    };
    use crate::contract::{
        NavigationError, NavigationErrorCode, PageLink, PageResult, RedirectHop,
    };

    fn result(url: &str, redirects: &[(&str, &str)], final_url: &str) -> PageResult {
        let examples: serde_json::Value =
            serde_json::from_str(crate::contract::EXAMPLES_JSON).unwrap();
        let mut result: PageResult =
            serde_json::from_value(examples["PageResult"][0].clone()).unwrap();
        url.clone_into(&mut result.url);
        final_url.clone_into(&mut result.final_url);
        result.redirects = redirects
            .iter()
            .map(|(from, location)| RedirectHop {
                url: (*from).to_owned(),
                status: 302,
                location: Some((*location).to_owned()),
            })
            .collect();
        // The example's own tab went through none of these.
        result.documents.clear();
        result.documents_unanswered.clear();
        result
    }

    fn check(url: &str, redirects: &[(&str, &str)], final_url: &str) -> Result<(), DeniedHop> {
        check_chain(
            &result(url, redirects, final_url),
            &SsrfPolicy::default(),
            DEFAULT_MAX_REDIRECTS,
        )
    }

    #[test]
    fn a_browser_may_reach_the_names_the_operator_listed_and_none_near_them() {
        // F613: asked for, as a redirect's target, as the last address and as
        // a document on the way, of a fetch as of a flow.
        let own = SsrfPolicy::new(false).with_private_names(["nas.home.arpa", "printer"]);
        let way = |to: &str| {
            let mut through = result("https://example.org/", &[], "https://example.org/");
            through.documents = vec![to.to_owned()];
            [
                result(to, &[], to),
                result("https://example.org/", &[("https://example.org/", to)], to),
                result("https://example.org/", &[], to),
                through,
            ]
        };
        for listed in ["http://nas.home.arpa/", "http://printer/"] {
            for page in way(listed) {
                assert_eq!(check_chain(&page, &own, 10), Ok(()), "{listed}");
                assert_eq!(check_capture(&page, &own, 10), Ok(()), "{listed}");
                let strict = SsrfPolicy::default();
                assert!(check_chain(&page, &strict, 10).is_err(), "{listed}");
                assert!(check_capture(&page, &strict, 10).is_err(), "{listed}");
            }
        }
        for near in [
            "http://tv.home.arpa/",
            "http://disk.nas.home.arpa/",
            "http://nas/",
            "http://localhost/",
        ] {
            for page in way(near) {
                assert!(check_chain(&page, &own, 10).is_err(), "{near}");
                assert!(check_capture(&page, &own, 10).is_err(), "{near}");
            }
        }
    }

    #[test]
    fn a_guarded_document_in_the_middle_of_the_way_is_refused() {
        // A script sent the tab to an address of the operator's network,
        // which sent it back: no redirect and no final address names it.
        let start = "https://example.com/";
        let mut page = result(start, &[], start);
        for hidden in ["http://127.0.0.1/admin", "http://169.254.169.254/latest"] {
            page.documents = vec![start.to_owned(), hidden.to_owned(), start.to_owned()];
            for denied in [
                check_chain(&page, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS),
                check_capture(&page, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS),
            ] {
                let DeniedHop { url, .. } = denied.unwrap_err();
                assert_eq!(url, hidden);
            }
        }
        // One that is no address is not passed over.
        page.documents = vec![start.to_owned(), "http://[zz]/x".to_owned()];
        let denied = check_chain(&page, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS);
        assert!(matches!(
            denied.unwrap_err().reason,
            SsrfDenial::InvalidUrl(_)
        ));
    }

    #[test]
    fn a_link_to_an_app_is_no_document_and_a_redirect_to_one_is_refused() {
        // Chrome announces the document of a link to an app, breaks it off
        // and leaves the tab on its page.
        let start = "https://example.com/";
        for app in [
            "zoommtg://join?id=1",
            "whatsapp:send",
            "mailto:a@b",
            "tel:1",
        ] {
            let mut page = result(start, &[], start);
            page.documents = vec![start.to_owned(), app.to_owned(), start.to_owned()];
            page.documents_unanswered = vec![1];
            for judged in [
                check_chain(&page, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS),
                check_capture(&page, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS),
            ] {
                assert_eq!(judged, Ok(()), "{app}");
            }
            assert_eq!(unanswered_addresses(&page), []);
            // A site's own redirect there is a hop of the chain.
            let mut led = result(start, &[(start, app)], start);
            led.documents = vec![start.to_owned()];
            let denied = check_chain(&led, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS);
            assert_eq!(denied.unwrap_err().url, app);
        }
    }

    #[test]
    fn a_flow_page_that_ended_on_a_local_document_names_where_its_tab_was() {
        let local = "blob:https://example.org/3f1c";
        let judged = |documents: &[&str]| {
            let mut page = result("about:blank", &[], local);
            page.documents = documents.iter().map(|&url| url.to_owned()).collect();
            check_capture(&page, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS)
        };
        assert_eq!(judged(&["https://example.org/", local]), Ok(()));
        let hidden = "http://169.254.169.254/latest";
        let denied = judged(&["https://example.org/", hidden, local]);
        assert_eq!(denied.unwrap_err().url, hidden);
        let unread = judged(&["an address of more than 8192 characters"]);
        assert!(matches!(
            unread.unwrap_err().reason,
            SsrfDenial::InvalidUrl(_)
        ));
        // So is one that says in the middle that it leaves some out.
        let [first, words, last] = [
            "https://example.org/",
            "more than 64 documents while the page was read",
            "https://example.org/last",
        ];
        let mut page = result(first, &[], last);
        page.documents = [first, words, last].map(str::to_owned).to_vec();
        for judged in [
            check_chain(&page, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS),
            check_capture(&page, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS),
        ] {
            // The words are nobody's address: the page's own is named.
            let denied = judged.unwrap_err();
            assert_eq!(denied.url, first);
            assert!(matches!(denied.reason, SsrfDenial::InvalidUrl(_)));
        }
    }

    #[test]
    fn the_addresses_that_never_answered_are_those_nothing_was_read_at() {
        let [start, off, gone, next] = [
            "https://example.com/",
            "https://example.com/off",
            "https://gone.example/",
            "https://example.com/next",
        ];
        let silent = |over: &dyn Fn(&mut PageResult)| {
            let mut page = result(start, &[], next);
            page.documents = [start, off, next].map(str::to_owned).to_vec();
            over(&mut page);
            let urls = unanswered_addresses(&page);
            urls.iter().map(ToString::to_string).collect::<Vec<_>>()
        };
        assert_eq!(silent(&|_| {}), [""; 0]);
        assert_eq!(silent(&|page| page.documents_unanswered = vec![1]), [off]);
        // Named twice, and answered once: it is no silent one.
        assert_eq!(
            silent(&|page| {
                page.documents = [start, off, next, off].map(str::to_owned).to_vec();
                page.documents_unanswered = vec![3];
                page.unanswered_url = Some(off.to_owned());
            }),
            [""; 0]
        );
        // The page the browser could not load, whoever reports it.
        let failed = |page: &mut PageResult| {
            gone.clone_into(&mut page.final_url);
            page.status = None;
            page.error = Some(NavigationError {
                code: NavigationErrorCode::NavigationFailed,
                message: "net::ERR_CONNECTION_REFUSED".to_owned(),
                net_error: None,
            });
        };
        assert_eq!(silent(&failed), [gone]);
        // One that did say a status was there.
        assert_eq!(
            silent(&|page| {
                failed(page);
                page.status = Some(403);
            }),
            [""; 0]
        );
        // The address that was asked for is the page's own.
        assert_eq!(
            silent(&|page| {
                failed(page);
                start.clone_into(&mut page.final_url);
            }),
            [""; 0]
        );
    }

    #[test]
    fn documents_are_no_redirects_and_local_ones_no_hops() {
        // More of them than redirects are allowed, and one no network saw.
        let start = "https://example.com/";
        let mut page = result(start, &[], start);
        let mut documents: Vec<String> = (0..DEFAULT_MAX_REDIRECTS + 5)
            .map(|at| format!("https://example.com/{at}"))
            .collect();
        documents.push("about:blank".to_owned());
        page.documents = documents;
        assert_eq!(
            check_chain(&page, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS),
            Ok(())
        );
        assert_eq!(document_hops(&page).len(), DEFAULT_MAX_REDIRECTS + 5);
    }

    #[test]
    fn an_address_that_never_answered_is_judged_apart_from_the_chain() {
        let judged = |unanswered: Option<&str>| {
            let mut page = result(
                "https://example.org/a",
                &[("https://example.org/a", "/b")],
                "https://example.org/b",
            );
            page.unanswered_url = unanswered.map(str::to_owned);
            // The chain says nothing of it.
            let chain = check_capture(&page, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS);
            assert_eq!(chain, Ok(()));
            check_unanswered(&page, &SsrfPolicy::default())
        };
        assert_eq!(judged(None), Ok(()));
        assert_eq!(judged(Some("https://pay.example/checkout")), Ok(()));
        // What names no site is nobody's to be booked to.
        assert_eq!(judged(Some("file:///etc/hosts")), Ok(()));
        for refused in [
            "http://10.0.0.5/admin",
            "http://169.254.169.254/latest",
            "http://localhost/",
            "http://example.org:22/",
        ] {
            let denied = judged(Some(refused)).unwrap_err();
            assert_eq!((denied.hop, denied.url.as_str()), (2, refused));
        }
    }

    #[test]
    fn a_page_that_was_captured_where_nothing_loaded_has_not_been_anywhere() {
        let capture = |url: &str, redirects: &[(&str, &str)], final_url: &str| {
            check_capture(
                &result(url, redirects, final_url),
                &SsrfPolicy::default(),
                DEFAULT_MAX_REDIRECTS,
            )
        };

        // A flow whose first page did not arrive: the tab is still empty,
        // or shows the browser's own error page.
        assert_eq!(capture("about:blank", &[], "about:blank"), Ok(()));
        assert_eq!(
            capture(
                "chrome-error://chromewebdata/",
                &[],
                "chrome-error://chromewebdata/"
            ),
            Ok(())
        );
        // As a navigation's page it is refused: nobody asks for one.
        assert!(check("about:blank", &[], "about:blank").is_err());

        // A page with an address is checked like any other,
        assert_eq!(
            capture("https://example.org/list", &[], "https://example.org/list"),
            Ok(())
        );
        let denied = capture("http://10.0.0.5/admin", &[], "http://10.0.0.5/admin").unwrap_err();
        assert_eq!(
            (denied.hop, denied.url.as_str()),
            (0, "http://10.0.0.5/admin")
        );
        let denied = capture(
            "https://example.org/a",
            &[("https://example.org/a", "http://169.254.169.254/x")],
            "http://169.254.169.254/x",
        )
        .unwrap_err();
        assert_eq!(denied.hop, 1);
        // also when the address it was read at had not caught up with the
        // one it was on a moment later.
        let denied = capture("about:blank", &[], "http://192.168.1.1/").unwrap_err();
        assert_eq!(denied.url, "http://192.168.1.1/");
        assert_eq!(capture("about:blank", &[], "https://example.org/"), Ok(()));
        // What is no URL at all is refused, as everywhere.
        assert!(capture("not a url", &[], "not a url").is_err());
    }

    #[test]
    fn a_page_the_browser_could_not_load_is_judged_where_it_was_sent() {
        // What a sidecar reports since F102 when the browser could not load
        // where a page went: the address the tab was sent to, never the
        // browser's own error page; a redirect it did not get beyond as a
        // hop of the chain.
        let start = "https://example.org/p";
        for target in [
            "http://10.0.0.1:8091/x",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::ffff:127.0.0.1]/",
        ] {
            // A page whose script moved it (meta refresh, location, a form).
            let moved = check(start, &[], target).unwrap_err();
            assert_eq!(moved.hop, 1, "{target}");
            // A redirect the browser was answered with.
            let redirected = check(start, &[(start, target)], target).unwrap_err();
            assert_eq!(redirected.hop, 1, "{target}");
        }
        // A redirect to a scheme the browser never asks the network for,
        // a local one included (F167): a server's redirect may only send a
        // browser to `http` or `https`, wherever the tab ended.
        for target in [
            "file:///etc/passwd",
            "ftp://example.org/x",
            "data:text/html,<b>x</b>",
            "javascript:alert(1)",
            "about:blank",
        ] {
            for final_url in [target, start] {
                let denied = check(start, &[(start, target)], final_url).unwrap_err();
                assert!(matches!(denied.reason, SsrfDenial::Scheme(_)), "{target}");
                assert_eq!(denied.hop, 1, "{target}");
                assert_eq!(denied.url, target);
            }
        }
        // A protocol-relative hop takes the scheme of the page before.
        let relative = check(start, &[(start, "//10.0.0.1/x")], "https://10.0.0.1/x").unwrap_err();
        assert_eq!(relative.url, "https://10.0.0.1/x");
    }

    #[test]
    fn a_page_whose_script_went_to_an_app_by_a_redirect_is_no_refused_hop() {
        // F689: the site was asked for the address that redirects, and the
        // tab keeps the page.
        let [page, hop] = ["https://example.org/", "https://example.org/r"];
        let mut stayed = result(page, &[], page);
        stayed.documents = vec![page.to_owned(), hop.to_owned()];
        for checked in [
            check_chain(&stayed, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS),
            check_capture(&stayed, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS),
        ] {
            assert_eq!(checked, Ok(()));
        }
        // What Firefox's page said before: as a typed address that leads
        // there does, it named a hop, and all of the page was refused.
        for app in ["mailto:a@shop.example", "tel:+4930123"] {
            let denied = check(page, &[(hop, app)], page).unwrap_err();
            assert!(matches!(denied.reason, SsrfDenial::Scheme(_)), "{app}");
            assert_eq!(denied.url, app);
        }
    }

    /// A page of `result`'s shape that the browser broke off with `net`.
    fn failed(url: &str, redirects: &[(&str, &str)], final_url: &str, net: &str) -> PageResult {
        let mut value = serde_json::to_value(result(url, redirects, final_url)).unwrap();
        value["error"] = serde_json::json!({
            "code": "navigation_failed",
            "message": format!("page.goto: net::{net} at {url}"),
            "net_error": net,
        });
        value["status"] = serde_json::Value::Null;
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_redirect_whose_location_does_not_parse_is_a_refused_hop_in_both_engines() {
        // QA round four's guard-02 (F242): Locations no browser follows.
        for target in [
            "http://qa.kage.test:99999/x",
            "http://[zz]/x",
            "http://:8091/x",
            "http://%zz/x",
        ] {
            let start = format!("https://example.org/guard?to={target}");
            // Firefox names the redirect and where it pointed, and ends
            // there (its error is `NS_ERROR_CORRUPTED_CONTENT`).
            let firefox = failed(
                &start,
                &[(&start, target)],
                target,
                "NS_ERROR_CORRUPTED_CONTENT",
            );
            let denied =
                check_chain(&firefox, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS).unwrap_err();
            assert_eq!((denied.hop, denied.url.as_str()), (1, target));
            assert_eq!(denied.reason, SsrfDenial::InvalidUrl(target.to_owned()));
            // Chrome refuses it before its debugger hears the answer: no
            // hop, the page where it was sent, and its error alone.
            let chrome = failed(&start, &[], &start, "ERR_INVALID_REDIRECT");
            for denied in [
                check_chain(&chrome, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS).unwrap_err(),
                check_capture(&chrome, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS).unwrap_err(),
            ] {
                assert_eq!((denied.hop, denied.url.as_str()), (1, start.as_str()));
                assert!(
                    matches!(&denied.reason, SsrfDenial::InvalidUrl(said) if said.contains("did not say")),
                    "{:?}",
                    denied.reason
                );
                assert!(denied.evidence().starts_with("redirect:1:"));
            }
        }
        // Behind redirects that were followed, the hop after the last.
        let chrome = failed(
            "https://example.org/a",
            &[("https://example.org/a", "/b")],
            "https://example.org/b",
            "ERR_INVALID_REDIRECT",
        );
        let denied =
            check_chain(&chrome, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS).unwrap_err();
        assert_eq!(
            (denied.hop, denied.url.as_str()),
            (2, "https://example.org/b")
        );
        // A hop the guard refuses by itself is named first, as it was.
        let chrome = failed(
            "https://example.org/a",
            &[("https://example.org/a", "http://10.0.0.1/b")],
            "http://10.0.0.1/b",
            "ERR_INVALID_REDIRECT",
        );
        let denied =
            check_chain(&chrome, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS).unwrap_err();
        assert_eq!(denied.url, "http://10.0.0.1/b");
        // Any other failure of the browser's is no refused hop.
        for net in [
            "ERR_TUNNEL_CONNECTION_FAILED",
            "ERR_UNSAFE_REDIRECT",
            "ERR_ABORTED",
        ] {
            let other = failed("https://example.org/a", &[], "https://example.org/a", net);
            assert_eq!(
                check_chain(&other, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS),
                Ok(()),
                "{net}"
            );
        }
    }

    #[test]
    fn the_hops_of_a_chain_are_its_network_addresses_numbered_as_the_check_numbers_them() {
        let hops = |page: &PageResult, capture: bool| -> Vec<(usize, String)> {
            let listed = if capture {
                super::capture_hops(page)
            } else {
                super::chain_hops(page)
            };
            listed
                .into_iter()
                .map(|(hop, url)| (hop, url.to_string()))
                .collect()
        };
        let page = result(
            "https://example.org/a",
            &[
                ("https://example.org/a", "/b"),
                ("https://example.org/b", "https://lan.example.org/c"),
            ],
            "https://lan.example.org/c#top",
        );
        assert_eq!(
            hops(&page, false),
            vec![
                (0, "https://example.org/a".to_owned()),
                (1, "https://example.org/b".to_owned()),
                (2, "https://lan.example.org/c".to_owned()),
            ]
        );
        // A script moved the page on; a local document is no hop.
        let moved = result("https://example.org/a", &[], "https://lan.example.org/x");
        assert_eq!(
            hops(&moved, false)[1],
            (1, "https://lan.example.org/x".to_owned())
        );
        let local = result("https://example.org/a", &[], "about:blank");
        assert_eq!(hops(&local, false).len(), 1);
        // A flow's page begins at its first address that is not local.
        let captured = result("about:blank", &[], "https://lan.example.org/x");
        assert_eq!(
            hops(&captured, true),
            vec![(0, "https://lan.example.org/x".to_owned())]
        );
        assert_eq!(
            hops(&result("about:blank", &[], "about:blank"), true),
            vec![]
        );
        // What is no URL has no hops; what cannot be joined ends them.
        assert_eq!(hops(&result("not a url", &[], "not a url"), false), vec![]);
        let broken = result("https://example.org/a", &[], "http://[::1");
        assert_eq!(hops(&broken, false).len(), 1);
        // The same numbering as the check's: a refused hop names the same
        // place in both.
        let refused = result(
            "https://example.org/a",
            &[("https://example.org/a", "http://10.0.0.5/admin")],
            "http://10.0.0.5/admin",
        );
        let denied =
            check_chain(&refused, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS).unwrap_err();
        assert!(
            hops(&refused, false)
                .iter()
                .any(|(hop, url)| *hop == denied.hop && *url == denied.url)
        );
    }

    #[test]
    fn a_public_chain_passes() {
        assert_eq!(
            check("https://example.org/", &[], "https://example.org/"),
            Ok(())
        );
        assert_eq!(
            check(
                "https://example.org/a",
                &[
                    ("https://example.org/a", "/b"),
                    ("https://example.org/b", "https://www.example.org/c"),
                ],
                "https://www.example.org/c",
            ),
            Ok(())
        );
        // A script moved the page on after the redirects.
        assert_eq!(
            check(
                "https://example.org/a",
                &[("https://example.org/a", "/b")],
                "https://shop.example.org/landing",
            ),
            Ok(())
        );
    }

    #[test]
    fn a_hop_to_a_denied_address_is_named_with_its_place_in_the_chain() {
        let denied = check(
            "https://example.org/a",
            &[
                (
                    "https://example.org/a",
                    "http://169.254.169.254/latest/meta-data/",
                ),
                ("http://169.254.169.254/latest/meta-data/", "/x"),
            ],
            "http://169.254.169.254/x",
        )
        .unwrap_err();
        assert_eq!(denied.hop, 1);
        assert_eq!(denied.url, "http://169.254.169.254/latest/meta-data/");
        assert!(
            matches!(
                denied.reason,
                SsrfDenial::IpLiteral(_)
                    | SsrfDenial::Address {
                        range: DeniedRange::CloudMetadata,
                        ..
                    }
            ),
            "{:?}",
            denied.reason
        );
        assert!(
            denied
                .evidence()
                .starts_with("redirect:1:http://169.254.169.254/")
        );
        assert!(denied.to_string().contains("hop 1"));
    }

    #[test]
    fn loopback_private_and_local_names_are_refused_wherever_they_appear() {
        for target in [
            "http://127.0.0.1:8090/v1/health",
            "http://localhost/",
            "http://10.0.0.5/",
            "http://[::1]/",
            "http://192.168.1.1/admin",
            "http://browser-chromium:8090/",
        ] {
            // As the final URL only (a script went there) ...
            let last = check("https://example.org/", &[], target);
            // ... and as a redirect target.
            let middle = check(
                "https://example.org/",
                &[("https://example.org/", target)],
                "https://example.org/after",
            );
            if target.contains("browser-chromium") {
                // A bare host name is a name the proxy resolves on its own
                // side; the guard has no address to judge it by.
                continue;
            }
            assert_eq!(last.unwrap_err().hop, 1, "{target}");
            assert_eq!(middle.unwrap_err().hop, 1, "{target}");
        }
    }

    #[test]
    fn the_first_url_is_checked_too() {
        let denied = check("http://127.0.0.1/", &[], "http://127.0.0.1/").unwrap_err();
        assert_eq!(denied.hop, 0);
        let denied = check("ftp://example.org/", &[], "ftp://example.org/").unwrap_err();
        assert!(matches!(denied.reason, SsrfDenial::Scheme(_)));
        let denied = check("not a url", &[], "not a url").unwrap_err();
        assert!(matches!(denied.reason, SsrfDenial::InvalidUrl(_)));
        let denied = check(
            "https://user:secret@example.org/",
            &[],
            "https://example.org/",
        )
        .unwrap_err();
        assert_eq!(denied.reason, SsrfDenial::Credentials);
    }

    #[test]
    fn a_page_that_ended_on_a_local_document_has_not_been_anywhere() {
        for local in [
            "about:blank",
            "chrome-error://chromewebdata/",
            "data:text/html,hello",
            "blob:https://example.org/3f1c",
        ] {
            assert_eq!(check("https://example.org/", &[], local), Ok(()), "{local}");
        }
        // But a navigation cannot start at one.
        assert!(check("about:blank", &[], "about:blank").is_err());
        // And what follows a local document is still checked.
        let mut odd = result("https://example.org/", &[], "http://127.0.0.1/");
        odd.redirects = vec![RedirectHop {
            url: "about:blank".to_owned(),
            status: 302,
            location: None,
        }];
        assert_eq!(
            check_chain(&odd, &SsrfPolicy::default(), DEFAULT_MAX_REDIRECTS)
                .unwrap_err()
                .hop,
            1
        );
    }

    #[test]
    fn a_literal_address_follows_the_policy_and_the_ranges_hold_either_way() {
        let page = result("https://93.184.216.34/", &[], "https://93.184.216.34/");
        assert!(check_chain(&page, &SsrfPolicy::default(), 10).is_err());
        let allow = SsrfPolicy::new(true);
        assert_eq!(check_chain(&page, &allow, 10), Ok(()));
        let private = result("https://10.1.2.3/", &[], "https://10.1.2.3/");
        assert!(check_chain(&private, &allow, 10).is_err());
    }

    #[test]
    fn more_hops_than_the_limit_are_refused() {
        let hops: Vec<(String, String)> = (0..4)
            .map(|index| {
                (
                    format!("https://example.org/{index}"),
                    format!("/{}", index + 1),
                )
            })
            .collect();
        let hops: Vec<(&str, &str)> = hops
            .iter()
            .map(|(from, to)| (from.as_str(), to.as_str()))
            .collect();
        let page = result("https://example.org/0", &hops, "https://example.org/4");
        assert_eq!(check_chain(&page, &SsrfPolicy::default(), 4), Ok(()));
        let denied = check_chain(&page, &SsrfPolicy::default(), 3).unwrap_err();
        assert_eq!(denied.reason, SsrfDenial::TooManyRedirects(3));
        assert_eq!(denied.hop, 4);
    }

    #[test]
    fn a_circle_of_redirects_is_a_chain_too_long_in_both_engines() {
        let [one, other] = ["https://example.org/a", "https://example.org/b"];
        let policy = SsrfPolicy::default();
        // What each browser lists of a circle before it gives up.
        for (name, listed) in [
            ("ERR_TOO_MANY_REDIRECTS", 19),
            ("NS_ERROR_REDIRECT_LOOP", 21),
        ] {
            let itself = vec![(one, "/a"); listed];
            let two: Vec<_> = [(one, "/b"), (other, "/a")]
                .into_iter()
                .cycle()
                .take(listed)
                .collect();
            for hops in [itself, two] {
                // The highest limit there may be is as many as a browser follows.
                for max in [DEFAULT_MAX_REDIRECTS, 20] {
                    let page = failed(one, &hops, one, name);
                    // A flow's page, where the browser shows its own.
                    let blank = failed("about:blank", &hops, one, name);
                    for checked in [
                        check_chain(&page, &policy, max),
                        check_capture(&page, &policy, max),
                        check_capture(&blank, &policy, max),
                    ] {
                        let denied = checked.unwrap_err();
                        assert_eq!(denied.reason, SsrfDenial::TooManyRedirects(max), "{name}");
                    }
                }
            }
        }
        // A page that sends the browser to itself, for a cookie say, is one hop each time.
        let again = result(one, &[(one, "/a"), (one, "")], one);
        assert_eq!(check_chain(&again, &policy, 2), Ok(()));
        let denied = check_chain(&again, &policy, 1).unwrap_err();
        assert_eq!(denied.reason, SsrfDenial::TooManyRedirects(1));
        assert_eq!(super::chain_hops(&again).len(), 3);
        // A page that could not be loaded for another reason went in no circle.
        let refused = failed(one, &[(one, "/a")], one, "ERR_CONNECTION_REFUSED");
        assert_eq!(check_chain(&refused, &policy, 1), Ok(()));
    }

    #[test]
    fn a_page_of_a_flow_may_follow_as_many_redirects_as_a_fetch() {
        // F570: a flow's page names the address it was read at, behind its
        // redirects, and the way back to the first of them is no hop.
        let hops = [
            ("https://example.org/0", "/1"),
            ("https://example.org/1", "/2"),
            ("https://example.org/2", "/3"),
        ];
        let [first, last] = ["https://example.org/0", "https://example.org/3"];
        // The second is what a `goto` leaves that was answered with no page.
        for page in [result(last, &hops, last), result(first, &hops, last)] {
            assert_eq!(check_capture(&page, &SsrfPolicy::default(), 3), Ok(()));
            let denied = check_capture(&page, &SsrfPolicy::default(), 2).unwrap_err();
            assert_eq!(denied.reason, SsrfDenial::TooManyRedirects(2));
            assert_eq!((denied.hop, denied.url.as_str()), (3, last));
            let numbered: Vec<_> = super::capture_hops(&page)
                .into_iter()
                .map(|(hop, url)| (hop, url.to_string()))
                .collect();
            let asked: Vec<_> = (0..4)
                .map(|hop| (hop, format!("https://example.org/{hop}")))
                .collect();
            assert_eq!(numbered, asked);
            assert_eq!(document_hops(&page), Vec::<(usize, url::Url)>::new());
        }
        // Nor is it one where a script moved the page on behind them, or
        // where the tab still shows the page before; it is judged all the
        // same.
        for page in [
            result(first, &hops, "https://example.org/on"),
            result(last, &hops, "https://example.org/on"),
        ] {
            assert_eq!(check_capture(&page, &SsrfPolicy::default(), 3), Ok(()));
        }
        let moved = result(first, &hops, "https://example.org/on");
        assert_eq!(check_chain(&moved, &SsrfPolicy::default(), 3), Ok(()));
        let moved = result(first, &hops, "http://10.0.0.5/admin");
        for denied in [
            check_chain(&moved, &SsrfPolicy::default(), 3).unwrap_err(),
            check_capture(&moved, &SsrfPolicy::default(), 3).unwrap_err(),
        ] {
            assert_eq!(
                (denied.hop, denied.url.as_str()),
                (4, "http://10.0.0.5/admin")
            );
            assert!(!matches!(denied.reason, SsrfDenial::TooManyRedirects(_)));
        }
        // The address a page was read at is judged where no hop names it.
        for (read_at, web) in [
            ("http://10.0.0.5/admin", true),
            ("file:///etc/passwd", false),
            ("not a url", false),
        ] {
            let page = result(read_at, &hops, last);
            let denied = check_capture(&page, &SsrfPolicy::default(), 3).unwrap_err();
            assert_eq!((denied.hop, denied.url.as_str()), (4, read_at));
            assert_eq!(document_hops(&page).len(), usize::from(web), "{read_at}");
        }
    }

    #[test]
    fn dropping_the_captures_keeps_the_record_and_none_of_the_content() {
        let mut page = result(
            "https://example.org/",
            &[("https://example.org/", "http://127.0.0.1/")],
            "http://127.0.0.1/",
        );
        assert!(page.dom_html.is_some() && !page.xhr.is_empty() && page.screenshot.is_some());
        page.xhr_dropped = 3;
        page.links = Some(vec![PageLink {
            url: "http://127.0.0.1/admin".to_owned(),
            text: "Admin".to_owned(),
            rel: Vec::new(),
            visible: true,
            furniture: false,
        }]);
        page.links_truncated = true;
        page.capture_notes = serde_json::from_value(serde_json::json!([
            { "capture": "screenshot", "kind": "cut", "message": "the page is too tall" },
        ]))
        .unwrap();
        assert_eq!(page.capture_notes.len(), 1);
        // F571: the name of a file is the site's own words, and what is
        // missing says what the refused page was.
        page.download =
            serde_json::from_value(serde_json::json!({ "file_name": "accounts.csv" })).unwrap();
        page.missing = serde_json::from_value(serde_json::json!([
            { "what": "dom_html", "reason": "no_document" },
        ]))
        .unwrap();
        assert!(page.download.is_some() && page.missing.len() == 1);
        page.challenge.vendors = vec!["cloudflare".to_owned()];
        page.challenge.script_hosts = vec!["scripts.lan".to_owned()];
        page.challenge.iframe_hosts = vec!["frames.lan".to_owned()];
        page.challenge.interstitial = true;
        page.challenge.marker = Some("cf-chl".to_owned());
        page.challenge.resolved = Some(false);
        page.challenge.waited_ms = 5;
        drop_captures(&mut page);
        // Every field but the record's own is empty, one the contract gains
        // later included.
        let empty = |value: &serde_json::Value| match value {
            serde_json::Value::Null => true,
            serde_json::Value::Bool(set) => !set,
            serde_json::Value::Number(number) => number.as_f64() == Some(0.0),
            serde_json::Value::String(text) => text.is_empty(),
            serde_json::Value::Array(items) => items.is_empty(),
            serde_json::Value::Object(_) => false,
        };
        let left = serde_json::to_value(&page).unwrap();
        for (name, value) in left.as_object().unwrap() {
            let record = [
                "url",
                "final_url",
                "status",
                "http_version",
                "redirects",
                "timing",
                "error",
                "behavior",
                "side_effects",
                "console_capture",
                "unanswered_url",
            ];
            let dropped = match value {
                serde_json::Value::Object(parts) => parts.values().all(empty),
                other => empty(other),
            };
            assert!(
                record.contains(&name.as_str()) || dropped,
                "{name} is left: {value}"
            );
        }
        assert_eq!(page.dom_html, None);
        assert_eq!(page.raw_body, None);
        assert_eq!(page.title, None);
        assert!(page.headers.is_empty() && page.xhr.is_empty() && page.console.is_empty());
        assert_eq!((page.screenshot, page.pdf), (None, None));
        // What happened is still told.
        assert_eq!(page.final_url, "http://127.0.0.1/");
        assert_eq!(page.redirects.len(), 1);
        assert_eq!(page.status, Some(200));
    }
}
