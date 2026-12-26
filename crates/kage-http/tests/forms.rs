//! The `POST` of a form and of a page's script without a body, as level 1
//! sends it, beside what the pinned browsers were captured sending
//! (`tests/fixtures/fingerprints/browser/`): the same headers in the same
//! order and spelling, over HTTP/2 and HTTP/1.1 (F663).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use bytes::Bytes;
use common::{TestEcho, TestProxy, factory, observation, spec};
use http::Method;
use kage_core::domain::ClaimedOs;
use kage_core::ssrf::SsrfPolicy;
use kage_http::selftest::browser_capture;
use kage_http::{FetchSpec, RequestKind};

/// The headers whose values are compared as well: those that name neither the
/// browser and its version nor the address of the test.
const SAME: [&str; 11] = [
    "accept-encoding",
    "cache-control",
    "connection",
    "content-length",
    "content-type",
    "priority",
    "sec-fetch-dest",
    "sec-fetch-mode",
    "sec-fetch-site",
    "sec-fetch-user",
    "upgrade-insecure-requests",
];

/// The values of [`SAME`] a request has, in its order.
fn same(headers: &[(String, String)]) -> Vec<(&str, &str)> {
    headers
        .iter()
        .filter(|(name, _)| SAME.contains(&name.to_ascii_lowercase().as_str()))
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_post_goes_out_as_the_real_browsers_were_captured_sending_it() {
    let proxy = TestProxy::start().await;
    let echo = TestEcho::start().await;
    echo.route_through(&proxy);
    let factory = factory(&echo);
    for (engine, major, profile, os) in [
        ("chromium", 155, "chrome_149", ClaimedOs::Linux),
        ("firefox", 156, "firefox_156", ClaimedOs::Windows),
    ] {
        let capture = browser_capture(engine, major).unwrap();
        for (request, kind, body) in [
            ("form_post_empty", RequestKind::Document, None),
            ("form_post_field", RequestKind::Document, Some("a=1")),
            ("fetch_post_empty", RequestKind::Fetch, None),
            ("xhr_post_empty", RequestKind::Xhr, None),
        ] {
            for (version, suffix) in [("h2", ""), ("http/1.1", "_http1")] {
                let address = |path: &str| {
                    if suffix.is_empty() {
                        TestEcho::url(path)
                    } else {
                        TestEcho::h1_url(path)
                    }
                };
                let what = format!("{engine} {request}{suffix}");
                let client = factory
                    .ephemeral(&spec(profile, os), &proxy.endpoint())
                    .unwrap();
                let mut asked = FetchSpec::get(address("/seen"), SsrfPolicy::new(false))
                    .header("Referer", address("/browser").as_str());
                asked.method = Method::POST;
                asked.kind = kind;
                asked.fetch_subresources = Some(false);
                if let Some(body) = body {
                    asked = asked.header("Content-Type", "application/x-www-form-urlencoded");
                    asked.body = Some(Bytes::from_static(body.as_bytes()));
                }
                let seen = observation(&client.fetch(&asked).await.unwrap().body);
                let real = &capture.requests[&format!("{request}{suffix}")];
                assert_eq!(
                    (seen.method.as_str(), seen.http_version.as_str()),
                    ("POST", version)
                );
                assert_eq!(
                    (real.method.as_str(), real.http_version.as_str()),
                    ("POST", version)
                );
                let names = |headers: &[(String, String)]| -> Vec<String> {
                    headers.iter().map(|(name, _)| name.clone()).collect()
                };
                assert_eq!(names(seen.headers()), names(&real.headers), "{what}");
                assert_eq!(same(seen.headers()), same(&real.headers), "{what}");
            }
        }
    }
}
