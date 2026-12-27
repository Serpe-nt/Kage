//! What a page says, read from the document a visit captured (spec §14):
//! its metadata, its structured data, its links, its main content as text
//! and as markdown, its headings, and whether it gave a reader anything at
//! all.
//!
//! Nothing here fetches anything. [`extract`] works on the one tree the
//! page reader of `kage-crawl` parsed ([`Document`]), with the same rules
//! for what a reader sees, so a crawl and an extraction never disagree
//! about a page, and a page is parsed once.
//!
//! - [`extract`]: everything `include: ["extract"]` returns.
//! - [`main_content`]: the main content alone.
//! - [`meta`]: what a page says about itself.
//! - [`is_no_selector`]: whether a caller's CSS selector is none.

#![forbid(unsafe_code)]

mod content;
mod dom;
pub mod meta;
mod render;
mod selector;
mod words;

pub use kage_crawl::html::Document;
use kage_crawl::html::MAX_ADDRESS;
use kage_crawl::site;
pub use selector::is_no_selector;
use serde::{Deserialize, Serialize};

use crate::meta::Named;
use crate::render::{Limits, MAX_HEADINGS, Mode, Rendered};

/// Name of this crate as recorded in its manifest.
pub const CRATE_NAME: &str = env!("CARGO_PKG_NAME");

/// A page whose main content has fewer words than this gave its reader
/// next to nothing, unless the configuration says another number: about
/// the 500 characters under which Readability distrusts its own result.
pub const DEFAULT_THIN_WORDS: usize = 80;

/// A heading of the main content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heading {
    /// 1 for `h1` to 6 for `h6`.
    pub level: u8,
    /// Its text.
    pub text: String,
    /// Its `id`, when it has one: the fragment that leads to it.
    pub id: Option<String>,
}

/// Why what was extracted is not the whole document (F122, F147).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Truncated {
    /// The body was cut at `max_body_bytes` (spec §9): the document is
    /// its first part.
    MaxBodyBytes,
    /// The parse stopped before the end of the page, at its time (F147) or
    /// because its tree held more than the page has bytes: the document is
    /// what was parsed until then.
    ParseTime,
    /// What is extracted reached the most an extraction holds: the
    /// document is whole.
    ExtractSize,
}

/// A link of a page that a reader can see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    /// Where it leads, as an absolute address, fragment included.
    pub url: String,
    /// Its text, white space collapsed.
    pub text: String,
    /// The tokens of its `rel`, in lower case.
    pub rel: Vec<String>,
    /// Whether it leads to a page of the site the page belongs to: the
    /// same registrable domain.
    pub same_site: bool,
}

/// The main content of a page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MainContent {
    /// As text: one block after another with an empty line between them,
    /// the items of a list and the rows of a table one to a line.
    pub text: String,
    /// As markdown.
    pub markdown: String,
    /// Its headings, in order; before them the page's headline, when the
    /// content holds no `h1`.
    pub headings: Vec<Heading>,
}

/// What of a page is extracted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// Whether the main content is also written as markdown.
    pub markdown: bool,
    /// Whether the links of the page are listed.
    pub links: bool,
    /// A page whose main content has fewer words is thin.
    pub thin_words: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            markdown: true,
            links: true,
            thin_words: DEFAULT_THIN_WORDS,
        }
    }
}

/// Everything extracted from a page (spec §14).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Extract {
    /// The `<title>` of the document.
    pub title: Option<String>,
    /// `<meta name="description">`.
    pub description: Option<String>,
    /// `<link rel="canonical">`, as an absolute address.
    pub canonical: Option<String>,
    /// The language the document says it is in.
    pub lang: Option<String>,
    /// When the page says it was published: in UTC (RFC 3339) when it
    /// names a zone, as written when it names none.
    pub published_at: Option<String>,
    /// When the page says it was last changed, in the same spelling.
    pub modified_at: Option<String>,
    /// `<meta>` elements that are neither OpenGraph nor a Twitter card: a
    /// name in lower case to every value it has, in document order.
    pub meta: Named,
    /// OpenGraph properties by their full name (`og:title`,
    /// `article:tag`).
    pub opengraph: Named,
    /// Twitter card properties by their full name (`twitter:card`).
    pub twitter: Named,
    /// Every JSON-LD value of the page, as the page wrote it.
    pub jsonld: Vec<serde_json::Value>,
    /// JSON-LD blocks that were left out: no JSON, or too many.
    pub jsonld_skipped: u32,
    /// The links a reader can see, in document order; `None` when they
    /// were not asked for.
    pub links: Option<Vec<Link>>,
    /// Whether the page held more links than are listed: too many, too much
    /// together, or one to an address that is too long.
    pub links_truncated: bool,
    /// The headings of the main content, in order; before them the page's
    /// headline, when the content holds no `h1`: the first that a reader
    /// sees and that is not in the page's furniture, one in the page's own
    /// `<header>` or after the content only when there is no other.
    pub headings: Vec<Heading>,
    /// The main content as text.
    pub text: String,
    /// The main content as markdown; `None` when it was not asked for.
    pub markdown: Option<String>,
    /// The words of `text`: what stands between white spaces, and every
    /// letter of a script written without them.
    pub word_count: u64,
    /// Whether the page gave a reader next to nothing: its main content
    /// has fewer words than the configured number. On the http path that
    /// is a page scripts would have filled, or a wall.
    pub thin_content: bool,
    /// Why this is not the whole document, when it is not: its body was
    /// cut, its parse stopped before its end, or the extraction reached
    /// the most it holds. `None` for a whole one.
    pub truncated: Option<Truncated>,
}

impl Extract {
    /// Leaves out of the links what the browser that rendered the page
    /// reports a reader cannot see (F123, D48): what a style sheet hides
    /// only a browser knows. `seen` is every link of the browser's
    /// document, where it leads and whether a reader sees it. A link is
    /// kept as often as the browser saw its address shown; an address the
    /// browser did not list is kept, for the markup did not hide it.
    pub fn leave_out_unseen<'a>(&mut self, seen: impl IntoIterator<Item = (&'a str, bool)>) {
        let Some(links) = self.links.as_mut() else {
            return;
        };
        let mut shown: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for (url, visible) in seen {
            let Ok(url) = url::Url::parse(url) else {
                continue;
            };
            let count = shown.entry(same_address(url.as_str())).or_insert(0);
            if visible {
                *count += 1;
            }
        }
        links.retain(|link| match shown.get_mut(&same_address(&link.url)) {
            None => true,
            Some(0) => false,
            Some(left) => {
                *left -= 1;
                true
            }
        });
    }
}

/// The characters that browsers and Kage's parser spell either as they
/// are or percent-encoded in a serialized address, and that delimit
/// nothing in any part of it: Firefox and Chrome encode `^` in a path,
/// as Kage's parser does since `url` 2.5.9, and Chrome encodes `|` too,
/// where Kage's parser keeps it (QA round three, extract-06). Either
/// spelling names the same address.
const SPELLED_EITHER_WAY: &[u8] = b"^|{}`<>\"' ";

/// An address in one spelling for comparing links: every percent-encoded
/// character of [`SPELLED_EITHER_WAY`] as itself, every other escape in
/// upper case. Only for telling two serialized addresses apart; never an
/// address to use.
fn same_address(url: &str) -> String {
    let bytes = url.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let escaped = (bytes[index] == b'%')
            .then(|| bytes.get(index + 1..index + 3))
            .flatten()
            .filter(|hex| hex.iter().all(u8::is_ascii_hexdigit))
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(byte) if SPELLED_EITHER_WAY.contains(&byte) => {
                out.push(byte);
                index += 3;
            }
            Some(_) => {
                out.push(b'%');
                out.extend(
                    bytes[index + 1..index + 3]
                        .iter()
                        .map(u8::to_ascii_uppercase),
                );
                index += 3;
            }
            None => {
                out.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Writes the main content, and says whether something of it was left out
/// at a limit.
fn found(
    content: &content::Content<'_>,
    document: &Document,
    markdown: bool,
) -> (MainContent, bool) {
    let resolve = |href: &str| document.resolve(href);
    let write = |mode| render::render_with(content, &resolve, mode, Limits::default());
    let text = write(Mode::Text);
    let markdown = if markdown {
        write(Mode::Markdown)
    } else {
        Rendered::default()
    };
    let mut cut = text.cut || markdown.cut;
    let mut headings = text.headings;
    if headings.iter().all(|heading| heading.level != 1)
        && let Some(headline) = content::headline(document.tree().tree.root(), content)
    {
        // The headline stands beside the content as often as in it.
        let headline = render::render_with(&headline, &resolve, Mode::Text, Limits::default());
        cut |= headline.cut;
        headings.splice(0..0, headline.headings);
        if headings.len() > MAX_HEADINGS {
            headings.truncate(MAX_HEADINGS);
            cut = true;
        }
    }
    let main = MainContent {
        markdown: markdown.text,
        text: text.text,
        headings: headings
            .into_iter()
            .map(|heading| Heading {
                level: heading.level,
                text: heading.text,
                id: heading.id,
            })
            .collect(),
    };
    (main, cut)
}

/// Finds the main content of a page and writes it as text and as markdown.
pub fn main_content(document: &Document) -> MainContent {
    let content = content::find(document.tree().tree.root());
    found(&content, document, true).0
}

/// Extracts everything `include: ["extract"]` returns from a page.
pub fn extract(document: &Document, options: &Options) -> Extract {
    let meta = meta::read(document);
    let content = content::find(document.tree().tree.root());
    let (main, cut) = found(&content, document, options.markdown);
    let (links, links_truncated) = if options.links {
        let page = document.page();
        let mut left_out = page.links_truncated;
        let links = page
            .links
            .into_iter()
            // A link the markup hides is one nobody can follow, and so is
            // one to an address no request can name.
            .filter(|link| {
                let fits = link.url.as_str().len() <= MAX_ADDRESS;
                left_out = left_out || !(link.hidden || fits);
                !link.hidden && fits
            })
            .map(|link| Link {
                same_site: site::same(&link.url, document.loaded_from()),
                url: link.url.into(),
                text: link.text,
                rel: link.rel,
            })
            .collect();
        (Some(links), left_out)
    } else {
        (None, false)
    };
    let word_count = words::count(&main.text);
    Extract {
        title: meta.title,
        description: meta.description,
        canonical: meta.canonical,
        lang: meta.lang,
        published_at: meta.published_at,
        modified_at: meta.modified_at,
        meta: meta.meta,
        opengraph: meta.opengraph,
        twitter: meta.twitter,
        jsonld: meta.jsonld,
        jsonld_skipped: meta.jsonld_skipped,
        links,
        links_truncated,
        headings: main.headings,
        text: main.text,
        markdown: options.markdown.then_some(main.markdown),
        word_count: u64::try_from(word_count).unwrap_or(u64::MAX),
        thin_content: word_count < options.thin_words,
        truncated: if document.cut() {
            Some(Truncated::ParseTime)
        } else {
            cut.then_some(Truncated::ExtractSize)
        },
    }
}

#[cfg(test)]
mod tests {
    use url::Url;

    use super::{
        CRATE_NAME, Document, MAX_ADDRESS, Options, Truncated, extract, main_content, render,
    };

    fn document(html: &str) -> Document {
        Document::parse(
            html,
            &Url::parse("https://www.shop.example/catalogue/item?id=7").unwrap(),
        )
    }

    fn article(paragraphs: usize) -> String {
        let paragraph = "<p>The harbour was quiet that morning, and the boats, which had come in late, lay \
                         side by side along the quay, their nets drying in the wind.</p>";
        format!(
            r#"<html lang="en"><head><title>The harbour</title>
            <meta name="description" content="A morning at the harbour.">
            <meta property="og:type" content="article"></head><body>
            <nav><a href="/">Home</a> <a href="https://other.example/x" rel="nofollow NoOpener">Elsewhere</a></nav>
            <div class="entry-content"><h1 id="top">The harbour</h1>{}
            <p><a href="/next#part">The next chapter</a> follows, and <a href="/hidden" style="display:none">this</a> does not.</p></div>
            <footer><a href="//blog.shop.example/about">About</a></footer></body></html>"#,
            paragraph.repeat(paragraphs)
        )
    }

    #[test]
    fn smoke() {
        assert_eq!(CRATE_NAME, "kage-extract");
    }

    /// What is extracted is read from text the http path decoded by its
    /// declaration (F100): the title, the text, the markdown and the links
    /// of a page written in another encoding say what it says, and the
    /// `<meta charset>` it carries changes nothing of it.
    #[test]
    fn a_decoded_document_is_extracted_as_it_says() {
        let words = (0..100)
            .map(|n| format!("wort{n}"))
            .collect::<Vec<_>>()
            .join(" ");
        let html = format!(
            "<html><head><meta charset=\"shift_jis\"><title>日本語 Café</title></head><body>\
             <article><h1>Straße München</h1><p>{words} <a href=\"/für\">für</a></p></article></body></html>"
        );
        let extracted = extract(&document(&html), &Options::default());
        assert_eq!(extracted.title.as_deref(), Some("日本語 Café"));
        assert!(
            extracted.text.starts_with("Straße München"),
            "{}",
            extracted.text
        );
        assert!(
            extracted
                .markdown
                .as_deref()
                .unwrap()
                .starts_with("# Straße München"),
        );
        assert_eq!(
            extracted.links.as_ref().unwrap()[0].url,
            "https://www.shop.example/f%C3%BCr"
        );
        assert!(!extracted.text.contains('\u{fffd}'));
    }

    #[test]
    fn a_page_is_extracted_whole() {
        let extracted = extract(&document(&article(6)), &Options::default());
        assert_eq!(extracted.title.as_deref(), Some("The harbour"));
        assert_eq!(
            extracted.description.as_deref(),
            Some("A morning at the harbour.")
        );
        assert_eq!(extracted.lang.as_deref(), Some("en"));
        assert_eq!(extracted.opengraph["og:type"], ["article"]);
        assert_eq!((extracted.canonical, extracted.published_at), (None, None));
        assert!(
            extracted
                .text
                .starts_with("The harbour\n\nThe harbour was quiet")
        );
        assert!(
            extracted
                .text
                .ends_with("The next chapter follows, and does not.")
        );
        let markdown = extracted.markdown.unwrap();
        assert!(markdown.starts_with("# The harbour\n\nThe harbour was quiet"));
        assert!(
            markdown.contains("[The next chapter](https://www.shop.example/next#part) follows")
        );
        assert_eq!(extracted.headings.len(), 1);
        assert_eq!(
            (
                extracted.headings[0].level,
                extracted.headings[0].id.as_deref()
            ),
            (1, Some("top"))
        );
        // Six paragraphs of 27 words, a heading of two and a line of seven.
        assert_eq!(extracted.word_count, 6 * 27 + 2 + 7);
        assert!(!extracted.thin_content);
        // The links a reader can see, where they lead and whose they are.
        let links = extracted.links.unwrap();
        let seen: Vec<(&str, bool)> = links
            .iter()
            .map(|link| (link.url.as_str(), link.same_site))
            .collect();
        assert_eq!(
            seen,
            [
                ("https://www.shop.example/", true),
                ("https://other.example/x", false),
                ("https://www.shop.example/next#part", true),
                ("https://blog.shop.example/about", true),
            ]
        );
        assert_eq!(links[1].rel, ["nofollow", "noopener"]);
        assert_eq!(links[2].text, "The next chapter");
        assert!(!extracted.links_truncated);
    }

    #[test]
    fn what_was_not_asked_for_is_not_there() {
        let options = Options {
            markdown: false,
            links: false,
            ..Options::default()
        };
        let extracted = extract(&document(&article(6)), &options);
        assert_eq!((extracted.markdown, extracted.links), (None, None));
        assert!(extracted.text.starts_with("The harbour"));
    }

    #[test]
    fn a_page_with_little_to_read_is_thin() {
        // Two paragraphs of 27 words, the heading's two and the line's seven.
        let short = extract(&document(&article(2)), &Options::default());
        assert_eq!(short.word_count, 63);
        assert!(short.thin_content);
        // The number is the configuration's: at exactly as many words a
        // page is not thin, one word under it is.
        let at = |thin_words| {
            extract(
                &document(&article(2)),
                &Options {
                    thin_words,
                    ..Options::default()
                },
            )
            .thin_content
        };
        assert!(!at(63));
        assert!(at(64));
        // A shell that scripts would fill says nothing at all.
        let shell = extract(
            &document(
                r#"<html><head><title>App</title></head><body><noscript>You need to enable JavaScript.</noscript>
                <div id="root"></div><div aria-hidden="true">Loading…</div><script src="/app.js"></script></body></html>"#,
            ),
            &Options::default(),
        );
        assert_eq!((shell.text.as_str(), shell.word_count), ("", 0));
        assert!(shell.thin_content);
        assert_eq!(shell.title.as_deref(), Some("App"));
        assert_eq!(main_content(&document("")).text, "");
    }

    /// F691: a script written without spaces is counted by its letters: a long
    /// article is not thin, a line that says the page loads is.
    #[test]
    fn a_long_article_in_chinese_is_not_thin() {
        let paragraph = "<p>每天早晨，渔民、面包师和农民在老广场上出售他们带来的东西。来得早的客人能找到最好的货物。</p>";
        let page = format!(
            "<article><h1>老市场的早晨</h1>{}</article>",
            paragraph.repeat(5)
        );
        let long = extract(&document(&page), &Options::default());
        assert_eq!(long.word_count, 6 + 5 * 40);
        assert!(!long.thin_content);
        let short = extract(
            &document("<main><p>正在加载，请稍候。</p></main>"),
            &Options::default(),
        );
        assert_eq!(short.word_count, 7);
        assert!(short.thin_content);
    }

    /// F694: the headline is in the headings wherever it stands, and in the
    /// text and the markdown only as a part of the content.
    #[test]
    fn a_headline_beside_the_content_is_in_the_headings() {
        let body = "<p>The harbour was quiet that morning, and the boats, which had come in late, \
                    lay side by side along the quay, their nets drying in the wind.</p>"
            .repeat(6);
        let headings = |html: &str| -> Vec<(u8, String, Option<String>)> {
            let extracted = extract(&document(html), &Options::default());
            assert!(!extracted.text.contains("Headline"), "{}", extracted.text);
            assert!(!extracted.markdown.unwrap().contains("Headline"));
            assert_eq!(
                extracted.headings,
                main_content(&document(html)).headings,
                "{html}"
            );
            extracted
                .headings
                .into_iter()
                .map(|heading| (heading.level, heading.text, heading.id))
                .collect()
        };
        let headline = || (1, "The Headline".to_owned(), None);
        let part = || (2, "A part".to_owned(), None);
        for html in [
            format!(
                "<h1>The <i>Headline</i></h1><div class=body>{body}<h2>A part</h2>{body}</div>"
            ),
            format!(
                "<article><header><h1>The Headline</h1></header>\
                 <div class=body>{body}<h2>A part</h2>{body}</div></article>"
            ),
            // One in the page's furniture, one that is hidden and one that is
            // only a picture is no headline; the first of the rest is.
            format!(
                "<div role=banner><h1>The site's Headline</h1></div><nav><h1>Headline</h1></nav>\
                 <h1 hidden>Hidden Headline</h1><dialog><h1>Closed Headline</h1></dialog>\
                 <h1><img src=logo.png alt=Logo></h1><h1>The Headline</h1><h1>Second Headline</h1>\
                 <div class=body>{body}<h2>A part</h2>{body}</div>"
            ),
        ] {
            assert_eq!(headings(&html), [headline(), part()], "{html}");
        }
        // A page without content has its headline too, with its id.
        assert_eq!(
            headings("<header><h1 id=top>The Headline</h1></header>"),
            [(1, "The Headline".to_owned(), Some("top".to_owned()))]
        );
        assert_eq!(headings("<p>x</p>"), []);

        // One in the page's own header gives way to any other.
        assert_eq!(
            headings(&format!(
                "<header><h1>The site's Headline</h1></header>\
                 <article><header><h1>The Headline</h1></header>\
                 <div class=body>{body}<h2>A part</h2></div></article>"
            )),
            [headline(), part()]
        );
        // The content's own is enough.
        let own = extract(
            &document(&format!(
                "<header><h1>The site</h1></header><div class=body><h1>Its own</h1>{body}</div>"
            )),
            &Options::default(),
        );
        assert_eq!(own.headings.len(), 1);
        assert_eq!(own.headings[0].text, "Its own");
        assert!(own.text.starts_with("Its own"));

        // The list keeps its limit.
        let many = extract(
            &document(&format!(
                "<h1>The Headline</h1><div class=body>{body}{}</div>",
                "<h2>A part</h2>".repeat(render::MAX_HEADINGS)
            )),
            &Options::default(),
        );
        assert_eq!(many.headings.len(), render::MAX_HEADINGS);
        assert_eq!(many.headings[0].text, "The Headline");
        assert_eq!(many.truncated, Some(Truncated::ExtractSize));
    }

    /// QA round one's extract-06 (F123): a link the browser reports hidden
    /// (a style sheet's `display: none`) is left out of `links`, as the
    /// crawl leaves it out; the same address shown elsewhere stays as often
    /// as it is shown, and one the browser did not list stays.
    #[test]
    fn what_the_browser_reports_hidden_is_no_link() {
        let html = r#"<html><body><article><p>Read <a href="/shown">shown</a> and <a class="x" href="/classhid">this</a>,
            <a href="/twice">once</a> <a class="x" href="/twice">twice</a>, <a href="/unlisted">unlisted</a>.</p></article></body></html>"#;
        let mut extracted = extract(&document(html), &Options::default());
        extracted.leave_out_unseen([
            ("https://www.shop.example/shown", true),
            ("https://www.shop.example/classhid", false),
            ("https://www.shop.example/twice", true),
            ("https://www.shop.example/twice", false),
            ("not a url", false),
        ]);
        let left: Vec<&str> = extracted
            .links
            .as_ref()
            .unwrap()
            .iter()
            .map(|link| link.url.as_str())
            .collect();
        assert_eq!(
            left,
            [
                "https://www.shop.example/shown",
                "https://www.shop.example/twice",
                "https://www.shop.example/unlisted"
            ]
        );
        // Without links asked for there is nothing to leave out.
        let mut lean = extract(
            &document(html),
            &Options {
                links: false,
                ..Options::default()
            },
        );
        lean.leave_out_unseen([("https://www.shop.example/shown", false)]);
        assert_eq!(lean.links, None);
    }

    /// QA round three's extract-06: the browser spells some characters of
    /// an address percent-encoded where Kage's parser keeps them (Firefox
    /// and Chrome `^` in a path, Chrome `|` too); the link it reports
    /// hidden is left out whatever the spelling, and an escape of a
    /// character that delimits is no other spelling of it.
    #[test]
    fn a_hidden_link_is_left_out_however_the_browser_spells_its_address() {
        let html = r#"<html><body><article><p>Read <a class="x" href="/h/pipe|x">a</a> <a class="x" href="/h/caret^x">b</a>
            <a class="x" href="/h/brace{x}">c</a> <a class="x" href="/h/q?a=`b`">d</a> <a href="/s/shown">shown</a>
            <a class="x" href="/h/slash%2Fx">e</a> <a href="/h/case%7cx">f</a></p></article></body></html>"#;
        let mut extracted = extract(&document(html), &Options::default());
        let kept: Vec<String> = extracted
            .links
            .as_ref()
            .unwrap()
            .iter()
            .map(|link| link.url.clone())
            .collect();
        // Kage's parser keeps `|` where Chrome encodes it, and encodes
        // `^` as Chrome does (since `url` 2.5.9).
        assert!(
            kept.contains(&"https://www.shop.example/h/pipe|x".to_owned()),
            "{kept:?}"
        );
        assert!(
            kept.contains(&"https://www.shop.example/h/caret%5Ex".to_owned()),
            "{kept:?}"
        );
        extracted.leave_out_unseen([
            // As Chrome 155 lists them.
            ("https://www.shop.example/h/pipe%7Cx", false),
            ("https://www.shop.example/h/caret%5Ex", false),
            ("https://www.shop.example/h/brace%7Bx%7D", false),
            ("https://www.shop.example/h/q?a=%60b%60", false),
            ("https://www.shop.example/s/shown", true),
            // `/h/slash/x` is another address than `/h/slash%2Fx`.
            ("https://www.shop.example/h/slash/x", false),
            ("https://www.shop.example/h/case%7Cx", true),
        ]);
        let left: Vec<&str> = extracted
            .links
            .as_ref()
            .unwrap()
            .iter()
            .map(|link| link.url.as_str())
            .collect();
        assert_eq!(
            left,
            [
                "https://www.shop.example/s/shown",
                "https://www.shop.example/h/slash%2Fx",
                "https://www.shop.example/h/case%7cx"
            ]
        );
        assert_eq!(
            super::same_address("https://a.example/%5e%7C%2f%zz%"),
            "https://a.example/^|%2F%zz%"
        );
    }

    #[test]
    fn an_extraction_that_reached_its_limit_says_so() {
        let words = "word ".repeat(render::MAX_HEADING_TEXT / 5 + 1);
        let page = format!("{}<h2>{words}</h2></main>", "<main><p>a</p>");
        let extracted = extract(&document(&page), &Options::default());
        assert_eq!(extracted.truncated, Some(Truncated::ExtractSize));
        assert!(extracted.text.ends_with(words.trim_end()));
        let json = serde_json::to_value(&extracted).unwrap();
        assert_eq!(json["truncated"], "extract_size");
    }

    #[test]
    fn a_link_no_request_can_name_is_left_out_and_said() {
        let path = "a".repeat(MAX_ADDRESS);
        let links = |attribute: &str| {
            let page = format!("<a href=\"/{path}\"{attribute}>long</a> <a href=\"/b\">b</a>");
            let extracted = extract(&document(&page), &Options::default());
            let urls = extracted.links.unwrap().into_iter().map(|link| link.url);
            (urls.collect::<Vec<_>>(), extracted.links_truncated)
        };
        let kept = vec!["https://www.shop.example/b".to_owned()];
        assert_eq!(links(""), (kept.clone(), true));
        // A hidden one was none to begin with.
        assert_eq!(links(" hidden"), (kept, false));
    }

    /// F147: a document whose parse stopped at its time says so; a whole
    /// one says nothing.
    #[test]
    fn an_extraction_of_a_cut_parse_says_so() {
        let base = Url::parse("https://www.shop.example/").unwrap();
        let whole = extract(&document(&article(6)), &Options::default());
        assert_eq!(whole.truncated, None);
        let cut = Document::parse_within(
            &article(6),
            &base,
            encoding_rs::UTF_8,
            std::time::Duration::ZERO,
        );
        let extracted = extract(&cut, &Options::default());
        assert_eq!(extracted.truncated, Some(Truncated::ParseTime));
        let json = serde_json::to_value(&extracted).unwrap();
        assert_eq!(json["truncated"], "parse_time");
    }
}
