//! Reading a page as a crawl needs it (spec §13): the links it holds and
//! the text it shows.
//!
//! [`read`] takes the HTML of a page (the document a browser rendered, or
//! the body the http path fetched) and the address it was loaded from, and
//! returns every link with the address it leads to, and the text of the page
//! twice: all of it, and what is left without the parts every page of a site
//! repeats (its navigation, header, footer and side bars), which is what two
//! pages are compared by.
//!
//! A link says whether the markup hides it: the `hidden` attribute, an
//! inline `display: none` or `visibility: hidden`, on the link or on
//! anything around it. Such a link is one no reader can follow, and a site
//! that plants one is looking for whoever does. The markup is all this
//! module sees; what a style sheet hides only a browser knows, and on the
//! browser path the browser is asked (spec §10.2).
//!
//! A page is parsed once. [`Document`] is that one tree: a crawl reads its
//! links and its text from it ([`Document::page`]), and extraction
//! (`kage-extract`, spec §14) reads everything else from the same tree
//! with the same rules for what is hidden and what is furniture.
//!
//! A page is hostile input, and how deep it nests is the site's choice.
//! Nothing here calls itself once per level: the parser keeps its open
//! elements on a stack of its own, and the walk that reads the links and
//! the text is a loop over the tree with a stack of what each open element
//! hands down. A page nested five thousand or fifty thousand elements deep
//! is read on the 2 MiB stack of a worker thread like any other (F97).
//!
//! The parse is bounded in time as the body is in bytes (F147): html5ever's
//! tree builder looks through every open element for some of the elements
//! it meets, so its time grows with the square of the nesting, and a page
//! of a few hundred kilobytes nested two hundred thousand deep would hold a
//! thread for minutes. The parser is fed the page in slices, and a parse
//! that has taken [`PARSE_BUDGET`] stops there: the document is what was
//! parsed until then, and says so ([`Document::cut`]).
//!
//! The tree is bounded by the page as well: a parse stops once its tree
//! holds more nodes, or more attributes, than the page has bytes
//! ([`MIN_TREE`] in a short page), and is told of as one that has had its
//! time.

use std::cell::Cell;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::time::{Duration, Instant};

use ego_tree::NodeId;
use ego_tree::iter::Edge;
use encoding_rs::Encoding;
use html5ever::TokenizerResult;
use html5ever::buffer_queue::BufferQueue;
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts};
use html5ever::tree_builder::{TreeBuilder, TreeBuilderOpts, TreeSink};
use kage_core::urlnorm::join_in;
use scraper::node::{Element, Node};
use scraper::{ElementRef, Html, HtmlTreeSink};
use url::Url;

/// How long the parse of one page may take. A page of ten megabytes that
/// nests as pages do is parsed in a fraction of a second, and one nested
/// fifty thousand elements deep in a few; past this the parse stops and
/// the document is what was parsed (F147).
pub const PARSE_BUDGET: Duration = Duration::from_secs(10);

/// How much of a page the parser is fed at a time; the clock is read
/// between two slices. Small enough that a slice of a page nested two
/// hundred thousand deep takes a fraction of a second.
const PARSE_SLICE: usize = 4096;

/// How many nodes, and how many attributes, the tree of any page may hold,
/// however short the page. The parser adds elements of its own: `html`,
/// `head` and `body` around a line of text, and an element that was left
/// open again in every block after it, which a list written with one tag
/// for the other has on each of its lines. Such a page is read whole, and a
/// tree of this size is some twenty megabytes.
const MIN_TREE: usize = 100_000;

/// The most links read from one page; a page with more is cut there.
pub const MAX_LINKS: usize = 5000;

/// The longest address a request may name, in bytes. A longer `<base href>`
/// is none. A link to a longer one is read, so that a crawl can say it
/// skipped it, and is none of an extraction's.
pub const MAX_ADDRESS: usize = 8 * 1024;

/// The longest text of a link, in bytes; a longer one is cut at a
/// character.
pub const MAX_LINK_TEXT: usize = 8 * 1024;

/// The most bytes the links of one page hold together (their addresses,
/// texts and `rel` tokens); a page with more is cut there.
pub const MAX_LINK_BYTES: usize = 8 * 1024 * 1024;

/// One link of a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// Where it leads: the `href` resolved against the page's base address,
    /// as it is written, fragment included.
    pub url: Url,
    /// The text of the link, white space collapsed, at most
    /// [`MAX_LINK_TEXT`] of it.
    pub text: String,
    /// The tokens of its `rel` attribute, in lower case.
    pub rel: Vec<String>,
    /// Whether the markup hides the link from a reader.
    pub hidden: bool,
    /// Whether it stands in what a site repeats on every page: inside
    /// navigation, a header, a footer or a side bar.
    pub furniture: bool,
}

/// What a crawl reads from a page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Page {
    /// The `<title>`, white space collapsed; empty without one.
    pub title: String,
    /// Every link to an `http` or `https` address, in document order. A
    /// link that occurs twice is listed twice.
    pub links: Vec<Link>,
    /// Whether the page held more links than are listed: more than
    /// [`MAX_LINKS`], or than [`MAX_LINK_BYTES`] hold.
    pub links_truncated: bool,
    /// The text a reader sees, white space collapsed.
    pub text: String,
    /// The same without navigation, header, footer and side bars; the whole
    /// text when the page marks none of them or little is left without.
    pub main_text: String,
}

/// Elements whose content is never text of the page.
pub const NOT_TEXT: [&str; 8] = [
    "script", "style", "noscript", "template", "head", "svg", "iframe", "object",
];

/// Elements that hold what a site repeats on every page.
const FURNITURE: [&str; 4] = ["nav", "header", "footer", "aside"];

/// The `role` values of the same.
const FURNITURE_ROLES: [&str; 4] = ["navigation", "banner", "contentinfo", "complementary"];

/// A main text of fewer words than this is no page of its own: the whole
/// text stands in for it.
const MIN_MAIN_WORDS: usize = 20;

/// Says which elements of a page their own markup hides, reading each
/// `style` once: the parser opens an element that was left open again in
/// the next block, and all that come of one tag share its attributes.
#[derive(Debug, Default)]
pub struct Hiding<'a> {
    /// What was said of a style, by where its text is. The page is
    /// borrowed for as long as this is asked, so no text moves.
    styles: HashMap<(*const u8, usize), bool>,
    page: PhantomData<&'a Element>,
}

impl<'a> Hiding<'a> {
    /// Whether an element's own markup hides it and everything inside it.
    pub fn hides(&mut self, element: &'a Element) -> bool {
        element.attr("hidden").is_some()
            || element.attr("style").is_some_and(|style| {
                *self
                    .styles
                    .entry((style.as_ptr(), style.len()))
                    .or_insert_with(|| style_hides(style))
            })
    }
}

/// Whether a `style` hides the element it stands on.
fn style_hides(style: &str) -> bool {
    style.split(';').any(|declaration| {
        let mut parts = declaration.splitn(2, ':');
        let property = parts.next().unwrap_or_default().trim();
        let value = parts
            .next()
            .unwrap_or_default()
            .trim()
            .trim_end_matches("!important")
            .trim();
        (property.eq_ignore_ascii_case("display") && value.eq_ignore_ascii_case("none"))
            || (property.eq_ignore_ascii_case("visibility")
                && (value.eq_ignore_ascii_case("hidden") || value.eq_ignore_ascii_case("collapse")))
    })
}

/// Whether an element holds what a site repeats on every page: navigation,
/// a header, a footer or a side bar, by its name or its ARIA role.
pub fn is_furniture(element: &Element) -> bool {
    FURNITURE.contains(&element.name())
        || element.attr("role").is_some_and(|role| {
            FURNITURE_ROLES
                .iter()
                .any(|known| role.eq_ignore_ascii_case(known))
        })
}

/// Appends text with one space between it and what is there, white space
/// collapsed.
pub fn push_text(out: &mut String, text: &str) {
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
}

/// The text inside an element, white space collapsed.
pub fn text_of(element: ElementRef<'_>) -> String {
    let mut out = String::new();
    for piece in element.text() {
        push_text(&mut out, piece);
    }
    out
}

/// The start of a text, at most `most` bytes of it, cut at a character.
pub fn cut_to(text: &str, most: usize) -> &str {
    if text.len() <= most {
        return text;
    }
    let mut end = most;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Whether an address written in a page names a scheme that is no web
/// page's (`mailto:`, `javascript:`, `data:`), told from its start alone:
/// `false` for one whose scheme does not end there.
pub fn names_no_page(href: &str) -> bool {
    let href = cut_to(href, 64).trim_start();
    let in_a_scheme = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.');
    let Some(end) = href.find(|c: char| !in_a_scheme(c)) else {
        return false;
    };
    let (scheme, rest) = href.split_at(end);
    rest.starts_with(':')
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && !scheme.eq_ignore_ascii_case("http")
        && !scheme.eq_ignore_ascii_case("https")
}

/// What the walk through the document carries from an element to what is
/// inside it.
#[derive(Clone, Copy)]
struct Inherited {
    /// Inside an element whose content is no text.
    silent: bool,
    /// Inside an element the markup hides.
    hidden: bool,
    /// Inside navigation, a header, a footer or a side bar.
    furniture: bool,
}

impl Inherited {
    /// Outside everything: the document's own element inherits nothing.
    const NOTHING: Self = Self {
        silent: false,
        hidden: false,
        furniture: false,
    };
}

/// A link the walk is inside of.
struct OpenLink {
    element: NodeId,
    /// Its place in the page's links.
    index: usize,
    /// Where its text begins in [`Reader::said`].
    from: usize,
}

struct Reader<'a> {
    base: &'a Url,
    encoding: &'static Encoding,
    page: Page,
    /// The links open around where the walk is, the outermost first.
    open_links: Vec<OpenLink>,
    /// The text read since the outermost open link began: the text of
    /// every open link is a part of it, so none is read twice.
    said: String,
    /// How many bytes the page's links may still hold.
    room: usize,
}

impl Reader<'_> {
    /// Reads every element under `root`, `root` included, in document
    /// order: its links, and its text where a reader sees it.
    ///
    /// One loop over the tree, with a stack that holds what every open
    /// element hands down to what is inside it; never a call per level of
    /// nesting, so that a page nested as deep as a site likes is read on a
    /// worker's stack (F97).
    fn read(&mut self, root: ElementRef<'_>) {
        let mut open: Vec<Inherited> = Vec::new();
        let mut hiding = Hiding::default();
        for edge in root.traverse() {
            match edge {
                Edge::Open(node) => match node.value() {
                    Node::Element(value) => {
                        let inherited = open.last().copied().unwrap_or(Inherited::NOTHING);
                        let name = value.name();
                        let here = Inherited {
                            silent: inherited.silent || NOT_TEXT.contains(&name),
                            hidden: inherited.hidden || hiding.hides(value),
                            furniture: inherited.furniture || is_furniture(value),
                        };
                        if (name == "a" || name == "area")
                            && let Some(href) = value.attr("href")
                        {
                            self.link(node.id(), value, href, here);
                        }
                        open.push(here);
                    }
                    Node::Text(text) => {
                        if !self.open_links.is_empty() {
                            push_text(&mut self.said, text);
                        }
                        // Text stands in the element that is open around it.
                        let Some(here) = open.last() else {
                            continue;
                        };
                        if !here.silent && !here.hidden {
                            push_text(&mut self.page.text, text);
                            if !here.furniture {
                                push_text(&mut self.page.main_text, text);
                            }
                        }
                    }
                    _ => {}
                },
                Edge::Close(node) => {
                    if matches!(node.value(), Node::Element(_)) {
                        open.pop();
                        self.end_link(node.id());
                    }
                }
            }
        }
    }

    fn link(&mut self, id: NodeId, element: &Element, href: &str, here: Inherited) {
        if names_no_page(href) {
            return;
        }
        if self.page.links.len() >= MAX_LINKS || self.room == 0 {
            self.page.links_truncated = true;
            return;
        }
        // What a browser does with the attribute: white space around it is
        // not part of the address, and its query is written in the
        // document's encoding (F161).
        let Some(url) = join_in(self.base, href.trim(), self.encoding) else {
            self.room = self.room.saturating_sub(href.len());
            return;
        };
        if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
            self.room = self.room.saturating_sub(href.len());
            return;
        }
        let rel = element.attr("rel").unwrap_or_default();
        let tokens = || rel.split_ascii_whitespace();
        let holds = url.as_str().len().max(href.len())
            + tokens()
                .map(|token| token.len() + size_of::<String>())
                .sum::<usize>()
                .max(rel.len());
        let fits = holds <= self.room;
        // One that is left out counts as well.
        self.room = self.room.saturating_sub(holds);
        if !fits {
            self.page.links_truncated = true;
            return;
        }
        self.open_links.push(OpenLink {
            element: id,
            index: self.page.links.len(),
            from: self.said.len(),
        });
        self.page.links.push(Link {
            url,
            // Known when the link ends.
            text: String::new(),
            rel: tokens().map(str::to_ascii_lowercase).collect(),
            hidden: here.hidden,
            furniture: here.furniture,
        });
    }

    /// Gives a link that ends its text.
    fn end_link(&mut self, element: NodeId) {
        let Some(ended) = self.open_links.pop_if(|link| link.element == element) else {
            return;
        };
        let text = self.said.get(ended.from..).unwrap_or_default().trim();
        let kept = cut_to(text, MAX_LINK_TEXT.min(self.room)).trim_end();
        if text.len().min(MAX_LINK_TEXT) > self.room {
            self.page.links_truncated = true;
        }
        self.room -= kept.len();
        if let Some(link) = self.page.links.get_mut(ended.index) {
            kept.clone_into(&mut link.text);
        }
        if self.open_links.is_empty() {
            self.said.clear();
        }
    }
}

/// The address relative links of a document resolve against: its first
/// `<base href>` when that is an `http` or `https` address no longer than
/// [`MAX_ADDRESS`], else the address the document was loaded from.
fn base_of(document: &Html, loaded_from: &Url, encoding: &'static Encoding) -> Url {
    document
        .tree
        .nodes()
        .filter_map(ElementRef::wrap)
        .find(|element| element.value().name() == "base" && element.value().attr("href").is_some())
        .and_then(|element| element.value().attr("href"))
        .and_then(|href| join_in(loaded_from, href.trim(), encoding))
        .filter(|base| matches!(base.scheme(), "http" | "https"))
        .filter(|base| base.as_str().len() <= MAX_ADDRESS)
        .unwrap_or_else(|| loaded_from.clone())
}

/// The parser's tree builder, up to the most its tree may hold. What the
/// tokenizer reads after that is left out.
struct Bounded {
    builder: TreeBuilder<NodeId, HtmlTreeSink>,
    /// The most nodes, and the most attributes.
    most: usize,
    /// How many of each there are.
    nodes: Cell<usize>,
    attributes: Cell<usize>,
}

impl Bounded {
    fn new(most: usize) -> Self {
        let sink = HtmlTreeSink::new(Html::new_document());
        Self {
            builder: TreeBuilder::new(sink, TreeBuilderOpts::default()),
            most,
            nodes: Cell::new(0),
            attributes: Cell::new(0),
        }
    }

    /// Whether the tree holds more than it may.
    fn is_over(&self) -> bool {
        self.nodes.get().max(self.attributes.get()) > self.most
    }

    /// Counts what the last token added to the tree.
    fn count(&self) {
        let html = self.builder.sink.0.borrow();
        let values = html.tree.values();
        let nodes = values.len();
        let added = nodes - self.nodes.replace(nodes);
        let attributes: usize = values
            .rev()
            .take(added)
            .filter_map(Node::as_element)
            .map(|element| element.attrs.len())
            .sum();
        self.attributes.set(self.attributes.get() + attributes);
    }
}

impl TokenSink for Bounded {
    type Handle = NodeId;

    fn process_token(&self, token: Token, line: u64) -> TokenSinkResult<NodeId> {
        // The end of the page closes what is open.
        if self.is_over() && !matches!(token, Token::EOFToken) {
            return TokenSinkResult::Continue;
        }
        let result = self.builder.process_token(token, line);
        self.count();
        result
    }

    fn end(&self) {
        self.builder.end();
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.builder
            .adjusted_current_node_present_but_not_in_html_namespace()
    }
}

/// Parses a page within a time: the tree, and whether the parse stopped
/// before the end of the page, at `budget` or because the tree held more
/// than the page has bytes.
fn parse_within(html: &str, budget: Duration) -> (Html, bool) {
    let started = Instant::now();
    let sink = Bounded::new(html.len().max(MIN_TREE));
    let tokenizer = Tokenizer::new(sink, TokenizerOpts::default());
    let input = BufferQueue::default();
    let mut rest = html;
    let mut cut = false;
    while !rest.is_empty() {
        if started.elapsed() > budget {
            cut = true;
            break;
        }
        let mut end = rest.len().min(PARSE_SLICE);
        while !rest.is_char_boundary(end) {
            end += 1;
        }
        let (slice, after) = rest.split_at(end);
        input.push_back(StrTendril::from_slice(slice));
        // The tokenizer comes back at every `</script>` and at a `<meta>`
        // that names an encoding: nothing here runs the one, and the text
        // is decoded already.
        while !matches!(tokenizer.feed(&input), TokenizerResult::Done) {}
        if tokenizer.sink.is_over() {
            break;
        }
        rest = after;
    }
    tokenizer.end();
    let cut = cut || tokenizer.sink.is_over();
    (tokenizer.sink.builder.sink.finish(), cut)
}

/// A page parsed once: the tree a crawl reads its links and its text from,
/// and the one extraction works on.
#[derive(Debug, Clone)]
pub struct Document {
    tree: Html,
    loaded_from: Url,
    base: Url,
    encoding: &'static Encoding,
    cut: bool,
}

impl Document {
    /// Parses a page.
    ///
    /// `loaded_from` is the address of the document after redirects;
    /// relative links resolve against it, or against the document's
    /// `<base href>`. Nothing here fails: markup that is no HTML at all is
    /// a page without links, and what it holds is its text.
    pub fn parse(html: &str, loaded_from: &Url) -> Self {
        Self::parse_in(html, loaded_from, encoding_rs::UTF_8)
    }

    /// Parses a page that was written in `encoding` (the one its bytes
    /// were decoded from, `html` being the text): a link's query is
    /// written in that encoding, as a browser writes it (F161). A tree a
    /// browser serialized has no bytes of its own and is
    /// [`Document::parse`]d.
    pub fn parse_in(html: &str, loaded_from: &Url, encoding: &'static Encoding) -> Self {
        Self::parse_within(html, loaded_from, encoding, PARSE_BUDGET)
    }

    /// [`Document::parse_in`] with a time of its own for the parse: past
    /// `budget` the parse stops, and the document is what was parsed until
    /// then ([`Document::cut`]).
    pub fn parse_within(
        html: &str,
        loaded_from: &Url,
        encoding: &'static Encoding,
        budget: Duration,
    ) -> Self {
        let (tree, cut) = parse_within(html, budget);
        let base = base_of(&tree, loaded_from, encoding);
        Self {
            tree,
            loaded_from: loaded_from.clone(),
            base,
            encoding,
            cut,
        }
    }

    /// Whether the parse stopped before the end of the page, at its time
    /// (F147) or because the tree held more than the page has bytes: the
    /// tree holds what came before.
    pub const fn cut(&self) -> bool {
        self.cut
    }

    /// The encoding the page was written in; UTF-8 for a tree a browser
    /// serialized.
    pub const fn encoding(&self) -> &'static Encoding {
        self.encoding
    }

    /// Where an address written in the page leads: resolved against its
    /// base, its query written in the page's encoding (F161). `None` when
    /// it is no URL.
    pub fn resolve(&self, href: &str) -> Option<Url> {
        join_in(&self.base, href.trim(), self.encoding)
    }

    /// The tree of the page.
    pub const fn tree(&self) -> &Html {
        &self.tree
    }

    /// The address the document was loaded from, after redirects.
    pub const fn loaded_from(&self) -> &Url {
        &self.loaded_from
    }

    /// The address relative links resolve against: the first `<base href>`
    /// that is an `http` or `https` address, else where the document was
    /// loaded from.
    pub const fn base(&self) -> &Url {
        &self.base
    }

    /// What a crawl reads from the page: its links and its text.
    pub fn page(&self) -> Page {
        self.page_within(MAX_LINK_BYTES)
    }

    /// [`Document::page`] with another limit on what its links hold
    /// together.
    fn page_within(&self, link_bytes: usize) -> Page {
        let mut reader = Reader {
            base: &self.base,
            encoding: self.encoding,
            page: Page::default(),
            open_links: Vec::new(),
            said: String::new(),
            room: link_bytes,
        };
        let root = self.tree.root_element();
        reader.page.title = root
            .descendent_elements()
            .find(|element| element.value().name() == "title")
            .map(text_of)
            .unwrap_or_default();
        reader.read(root);
        let mut page = reader.page;
        if page.main_text.split(' ').count() < MIN_MAIN_WORDS {
            page.main_text.clone_from(&page.text);
        }
        page
    }
}

/// Reads a page: its links and its text. [`Document::parse`] and
/// [`Document::page`] in one step, for whoever needs nothing else of the
/// tree.
pub fn read(html: &str, loaded_from: &Url) -> Page {
    Document::parse(html, loaded_from).page()
}

#[cfg(test)]
mod tests {
    use scraper::node::Node;
    use url::Url;

    use std::time::{Duration, Instant};

    use scraper::Html;

    use super::{
        Document, MAX_ADDRESS, MAX_LINK_TEXT, MAX_LINKS, MIN_TREE, PARSE_BUDGET, Page, cut_to,
        names_no_page, read,
    };

    fn page(html: &str) -> Page {
        read(
            html,
            &Url::parse("https://shop.example/catalogue/list?page=2").unwrap(),
        )
    }

    fn hrefs(page: &Page) -> Vec<&str> {
        page.links.iter().map(|link| link.url.as_str()).collect()
    }

    /// The reader takes text that is already decoded (F100: the http path
    /// decodes a body by its declaration before anything reads it). What the
    /// document's own `<meta charset>` says is no part of the reading, and a
    /// link whose path is not ASCII is the address a browser asks for: its
    /// path in UTF-8, percent-encoded, whatever the page was written in.
    #[test]
    fn a_decoded_document_is_read_as_it_says_and_its_links_as_a_browser_asks() {
        let read = page(
            "<html><head><meta charset=\"iso-8859-1\"><title>Café</title></head><body>\
             <p>Straße München <a href=\"/für\">für</a> <a href=\"日本語?q=1\">日本語</a></p>\
             </body></html>",
        );
        assert_eq!(read.title, "Café");
        assert!(
            read.main_text.contains("Straße München"),
            "{}",
            read.main_text
        );
        assert_eq!(
            hrefs(&read),
            [
                "https://shop.example/f%C3%BCr",
                "https://shop.example/catalogue/%E6%97%A5%E6%9C%AC%E8%AA%9E?q=1",
            ]
        );
        assert_eq!(read.links[0].text, "für");
    }

    #[test]
    fn links_resolve_against_the_address_of_the_page() {
        let read = page(
            r##"<html><body>
            <a href="/a">absolute path</a>
            <a href="b">relative</a>
            <a href="../c?x=1#part">up, with a query and a fragment</a>
            <a href="?page=3">only a query</a>
            <a href="#top">only a fragment</a>
            <a href="//cdn.example/d">another host, same scheme</a>
            <a href="http://Other.Example:8080/e">another site</a>
            <a href="  /padded  ">white space around</a>
            </body></html>"##,
        );
        assert_eq!(
            hrefs(&read),
            [
                "https://shop.example/a",
                "https://shop.example/catalogue/b",
                "https://shop.example/c?x=1#part",
                "https://shop.example/catalogue/list?page=3",
                "https://shop.example/catalogue/list?page=2#top",
                "https://cdn.example/d",
                "http://other.example:8080/e",
                "https://shop.example/padded",
            ]
        );
        assert_eq!(read.links[0].text, "absolute path");
        assert!(read.links.iter().all(|link| !link.hidden));
        assert!(!read.links_truncated);
    }

    #[test]
    fn a_base_element_moves_what_relative_links_resolve_against() {
        let read = page(
            r#"<html><head><base href="https://shop.example/elsewhere/"></head>
            <body><a href="x">x</a><a href="/y">y</a></body></html>"#,
        );
        assert_eq!(
            hrefs(&read),
            ["https://shop.example/elsewhere/x", "https://shop.example/y"]
        );
        // A base that is no web address is not one.
        let odd = page(r#"<base href="javascript:void(0)"><a href="x">x</a>"#);
        assert_eq!(hrefs(&odd), ["https://shop.example/catalogue/x"]);
        // Nor is a base without an address.
        let empty = page(r#"<base target="_blank"><a href="x">x</a>"#);
        assert_eq!(hrefs(&empty), ["https://shop.example/catalogue/x"]);
    }

    #[test]
    fn what_is_no_page_address_is_no_link() {
        let read = page(
            r#"<a href="mailto:someone@example.org">mail</a>
            <a href="javascript:void(0)">script</a>
            <a href="tel:+431234567">phone</a>
            <a href="data:text/plain,hello">data</a>
            <a href="ftp://files.example/a">ftp</a>
            <a>no address</a>
            <a href="http://">no host</a>
            <a href="https://[bad">not an address</a>
            <a href="/kept">kept</a>
            <map><area href="/from-a-map" alt="map"></map>
            <link rel="stylesheet" href="/style.css">"#,
        );
        assert_eq!(
            hrefs(&read),
            [
                "https://shop.example/kept",
                "https://shop.example/from-a-map"
            ]
        );
    }

    #[test]
    fn elements_of_one_tag_are_hidden_as_it_says() {
        let other = "color: red;".repeat(200);
        for (style, hidden) in [("display: none", true), ("display: block", false)] {
            // The `<b>` is opened again in the second paragraph.
            let read = page(&format!(
                "<p><b style=\"{other}{style};{other}\"><a href=\"/a\">a</a>\
                 <p><a href=\"/b\">b</a></b><p style=\"{other}\"><a href=\"/c\">c</a>"
            ));
            let said: Vec<bool> = read.links.iter().map(|link| link.hidden).collect();
            assert_eq!(said, [hidden, hidden, false]);
        }
    }

    #[test]
    fn a_link_the_markup_hides_says_so() {
        let read = page(
            r#"<a href="/seen">seen</a>
            <a href="/none" style="display:none">hidden</a>
            <a href="/none-spaced" style="color: red; DISPLAY : None !important">hidden</a>
            <a href="/invisible" style="visibility:hidden">hidden</a>
            <a href="/attribute" hidden>hidden</a>
            <div style="display: none"><p><a href="/inside">inside a hidden box</a></p></div>
            <p hidden><a href="/inside-attribute">inside</a></p>
            <a href="/block" style="display:block">shown</a>
            <a href="/visible" style="visibility: visible; display: inline">shown</a>
            <a href="/aria" aria-hidden="true">shown to the eye</a>"#,
        );
        let hidden: Vec<(&str, bool)> = read
            .links
            .iter()
            .map(|link| (link.url.path(), link.hidden))
            .collect();
        assert_eq!(
            hidden,
            [
                ("/seen", false),
                ("/none", true),
                ("/none-spaced", true),
                ("/invisible", true),
                ("/attribute", true),
                ("/inside", true),
                ("/inside-attribute", true),
                ("/block", false),
                ("/visible", false),
                ("/aria", false),
            ]
        );
        // What is hidden is no text of the page either.
        assert_eq!(read.text, "seen shown shown shown to the eye");
    }

    #[test]
    fn rel_is_read_as_its_tokens() {
        let read = page(
            r#"<a href="/a" rel="NoFollow  noopener">a</a><a href="/b">b</a><a href="/c" rel="">c</a>"#,
        );
        assert_eq!(read.links[0].rel, ["nofollow", "noopener"]);
        assert_eq!(read.links[1].rel, Vec::<String>::new());
        assert_eq!(read.links[2].rel, Vec::<String>::new());
    }

    #[test]
    fn the_text_is_what_a_reader_sees() {
        let read = page(
            r#"<!doctype html><html><head><title>  A  title
            </title><style>p { color: red }</style><script>var hidden = 1;</script></head>
            <body><h1>Heading</h1>
            <p>First   paragraph,
               on two lines.</p>
            <script>document.write("never text")</script>
            <noscript>not text for a browser</noscript>
            <template><p>nor this</p></template>
            <svg><text>nor a drawing</text></svg>
            <p>Second <b>bold</b> paragraph.</p></body></html>"#,
        );
        assert_eq!(read.title, "A title");
        assert_eq!(
            read.text,
            "Heading First paragraph, on two lines. Second bold paragraph."
        );
        assert_eq!(read.main_text, read.text);
    }

    #[test]
    fn the_main_text_leaves_out_what_every_page_repeats() {
        let article = "word ".repeat(30);
        let read = page(&format!(
            r#"<body><header><p>The site's name</p></header>
            <nav><a href="/">Home</a> <a href="/list">List</a></nav>
            <div role="navigation">Breadcrumbs</div>
            <main><h1>Title</h1><p>{article}</p><aside>Related things</aside></main>
            <div role="complementary">A side bar</div>
            <footer>Imprint</footer><div role="contentinfo">Legal</div></body>"#
        ));
        assert_eq!(read.main_text, format!("Title {}", article.trim()));
        assert!(
            read.text
                .starts_with("The site's name Home List Breadcrumbs Title word")
        );
        assert!(
            read.text
                .ends_with("Related things A side bar Imprint Legal")
        );
        // Links in the furniture are links all the same, and say where
        // they stand: a reader goes through the text before the menu.
        assert_eq!(
            hrefs(&read),
            ["https://shop.example/", "https://shop.example/list"]
        );
        assert!(read.links.iter().all(|link| link.furniture));
        let mixed = page(
            r#"<main><p><a href="/a">in the text</a></p>
            <aside><a href="/b">beside it</a></aside></main>
            <div role="contentinfo"><a href="/c">below it</a></div>"#,
        );
        assert_eq!(
            mixed
                .links
                .iter()
                .map(|link| link.furniture)
                .collect::<Vec<_>>(),
            [false, true, true]
        );

        // A page that is all furniture has no main text of its own: the
        // whole text stands in.
        let thin = page("<nav>Home List About</nav><main><p>Nothing here.</p></main>");
        assert_eq!(thin.main_text, "Home List About Nothing here.");
    }

    #[test]
    fn a_page_with_too_many_links_is_cut_and_says_so() {
        let many = (0..MAX_LINKS + 3)
            .map(|index| format!(r#"<a href="/p{index}">p</a>"#))
            .collect::<Vec<_>>()
            .concat();
        let read = page(&many);
        assert_eq!(read.links.len(), MAX_LINKS);
        assert!(read.links_truncated);
        assert_eq!(
            read.links.last().unwrap().url.path(),
            format!("/p{}", MAX_LINKS - 1)
        );
    }

    #[test]
    fn an_address_longer_than_a_request_may_name_is_a_link_and_no_base() {
        let start = "https://shop.example/";
        let fits = "a".repeat(MAX_ADDRESS - start.len());
        // A crawl counts a link it cannot follow as skipped, so it is told
        // of it (F139).
        let read = page(&format!(
            "<a href=\"/{fits}a\">long</a><a href=\"/b\">b</a>"
        ));
        let lengths: Vec<usize> = hrefs(&read).iter().map(|href| href.len()).collect();
        assert_eq!(lengths, [MAX_ADDRESS + 1, start.len() + 1]);
        assert!(!read.links_truncated);
        let based = page(&format!("<base href=\"/{fits}a/\"><a href=\"x\">x</a>"));
        assert_eq!(hrefs(&based), ["https://shop.example/catalogue/x"]);
        assert!(!based.links_truncated);
    }

    #[test]
    fn a_scheme_that_is_no_web_pages_is_told_from_the_start_of_an_address() {
        for other in [
            "mailto:a@b.example",
            " JavaScript:void(0)",
            "data:,x",
            "a.b+c-d:e",
        ] {
            assert!(names_no_page(other), "{other}");
        }
        for page in [
            "http://a.example/",
            " HTTPS://a.example/",
            "/a:b",
            "a/b:c",
            "?q=a:b",
            "#a:b",
            "a",
            "",
            ":a",
            "1a:b",
        ] {
            assert!(!names_no_page(page), "{page}");
        }
    }

    #[test]
    fn a_links_text_is_what_stands_in_it() {
        let read = page(
            r#"<p>before <a href="/outer"> the <b>out</b>er
            <span><svg><a href="/inner">inner  one</a></svg></span> end </a> after
            <a href="/empty"></a><a href="/last">la<i>st</i></a><map><area href="/area"></map>"#,
        );
        let texts: Vec<(&str, &str)> = read
            .links
            .iter()
            .map(|link| (link.url.path(), link.text.as_str()))
            .collect();
        assert_eq!(
            texts,
            [
                ("/outer", "the out er inner one end"),
                ("/inner", "inner one"),
                ("/empty", ""),
                ("/last", "la st"),
                ("/area", ""),
            ]
        );
        let long = page(&format!(
            "<a href=\"/a\">{}</a>",
            "\u{e9}".repeat(MAX_LINK_TEXT)
        ));
        assert_eq!(long.links[0].text, "\u{e9}".repeat(MAX_LINK_TEXT / 2));
        assert!(!long.links_truncated);
        assert_eq!(cut_to("a\u{e9}", 2), "a");
        assert_eq!(cut_to("a\u{e9}", 3), "a\u{e9}");
    }

    #[test]
    fn the_links_of_a_page_hold_so_much_together_and_no_more() {
        let loaded_from = Url::parse("https://a.example/").unwrap();
        let html = r#"<a href="/1">one</a><a href="/2" rel="x">two</a><a href="/3">three</a>"#;
        let document = Document::parse(html, &loaded_from);
        let first = "https://a.example/1".len() + "one".len();
        let second = first + 1 + size_of::<String>();
        let read = |most: usize| {
            let page = document.page_within(most);
            let texts = page.links.into_iter().map(|link| link.text);
            (texts.collect::<Vec<_>>().join(" "), page.links_truncated)
        };
        assert_eq!(read(1000), ("one two three".to_owned(), false));
        assert_eq!(read(first + second), ("one two".to_owned(), true));
        assert_eq!(read(first + second - 1), ("one tw".to_owned(), true));
        assert_eq!(read(first + 1), ("one".to_owned(), true));
        assert_eq!(read(0), (String::new(), true));
        // A `rel` counts as it is written.
        let spaced = r#"<a href="/1" rel="    ">one</a>"#;
        let spaced = Document::parse(spaced, &loaded_from);
        assert!(!spaced.page_within(first + 4).links_truncated);
        assert!(spaced.page_within(first + 3).links_truncated);
    }

    #[test]
    fn a_document_is_parsed_once_and_read_as_often_as_wanted() {
        let loaded_from = Url::parse("https://shop.example/catalogue/list?page=2").unwrap();
        let html = r#"<html><head><base href="/elsewhere/"><title>T</title></head>
            <body><nav><a href="menu">menu</a></nav><p>Some text.</p></body></html>"#;
        let document = Document::parse(html, &loaded_from);
        assert_eq!(document.loaded_from(), &loaded_from);
        assert_eq!(document.base().as_str(), "https://shop.example/elsewhere/");
        assert_eq!(document.tree().root_element().value().name(), "html");
        // The same page every time, and the one `read` gives.
        assert_eq!(document.page(), document.page());
        assert_eq!(document.page(), read(html, &loaded_from));
        assert_eq!(
            hrefs(&document.page()),
            ["https://shop.example/elsewhere/menu"]
        );
    }

    #[test]
    fn what_is_no_html_reads_as_text_without_links() {
        let plain = page("just a line of text");
        assert_eq!(plain.text, "just a line of text");
        assert_eq!(plain.links, Vec::new());
        assert_eq!(plain.title, "");
        let empty = page("");
        assert_eq!(empty, Page::default());
        // A document cut off in the middle of a tag still gives what it had.
        let cut = page(r#"<p>before <a href="/kept">kept</a> and <a href="/lo"#);
        assert_eq!(hrefs(&cut), ["https://shop.example/kept"]);
        assert!(cut.text.starts_with("before kept and"));
    }

    /// F147: a page is parsed in slices and the same tree comes of it as of
    /// one parse, a character of several bytes on a slice's edge included;
    /// a parse that has had its time stops, and the document says so.
    #[test]
    fn the_parse_is_bounded_in_time_and_says_when_it_stopped() {
        let loaded_from = Url::parse("https://shop.example/").unwrap();
        // Long enough for many slices, with characters of two, three and
        // four bytes everywhere.
        let paragraphs = (0..2_000)
            .map(|n| format!("<p>Ünïcødé ✓ 🦀 {n} <a href=\"/p{n}\">p{n}</a></p>"))
            .collect::<Vec<_>>()
            .concat();
        let html =
            format!("<html><head><title>Slices</title></head><body>{paragraphs}</body></html>");
        let whole = Document::parse(&html, &loaded_from);
        assert!(!whole.cut());
        assert_eq!(whole.tree().html(), Html::parse_document(&html).html());
        let page = whole.page();
        assert_eq!(page.title, "Slices");
        assert_eq!(page.links.len(), 2_000);
        assert!(page.text.ends_with("Ünïcødé ✓ 🦀 1999 p1999"));

        // No time at all: nothing is parsed but what the parser makes of
        // nothing, and the document says it was cut.
        let none = Document::parse_within(&html, &loaded_from, encoding_rs::UTF_8, Duration::ZERO);
        assert!(none.cut());
        assert_eq!(none.page().links, Vec::new());

        // The finding's shape: a page nested deep enough that its parse
        // would take minutes stops within its time, with what came first.
        let deep = format!(
            "<title>Deep</title><p>first <a href=\"/first\">link</a></p>{}<p>last</p>",
            "<div>".repeat(200_000)
        );
        let started = Instant::now();
        let cut = Document::parse_within(
            &deep,
            &loaded_from,
            encoding_rs::UTF_8,
            Duration::from_millis(300),
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        assert!(cut.cut());
        let page = cut.page();
        assert_eq!(page.title, "Deep");
        assert_eq!(hrefs(&page), ["https://shop.example/first"]);
        assert!(!page.text.contains("last"));
    }

    #[test]
    fn a_parse_stops_once_its_tree_holds_more_than_its_page() {
        let loaded_from = Url::parse("https://shop.example/").unwrap();
        let parse = |html: &str| Document::parse(html, &loaded_from);
        let tags = |attributes: &str| {
            let each: Vec<String> = (0..100).map(|n| format!("<b a{n}{attributes}>")).collect();
            format!("<p>{}", each.concat())
        };
        let before = "<title>Marks</title><a href=\"/first\">first</a>";
        let nodes = |document: &Document| document.tree().tree.values().len();
        let attributes = |document: &Document| -> usize {
            let elements = document.tree().tree.values().filter_map(Node::as_element);
            elements.map(|element| element.attrs.len()).sum()
        };

        // Elements left open are opened again in the next paragraph. A long
        // page has room for as many as it has bytes, any other for so many.
        let long = format!("<!--{}-->", " ".repeat(MIN_TREE));
        for start in ["", &long] {
            let marked = format!("{before}{start}{}{}", tags(""), "<p>x".repeat(5000));
            let page = format!("{marked}<p>last");
            let cut = parse(&page);
            let most = page.len().max(MIN_TREE);
            assert!(cut.cut());
            // It is over with one token, and nothing comes after that.
            let nodes = nodes(&cut);
            assert!(nodes > most && nodes <= most + 200, "{nodes} of {most}");
            assert_eq!(cut.page().title, "Marks");
            assert_eq!(hrefs(&cut.page()), ["https://shop.example/first"]);
            assert!(!cut.page().text.contains("last"));
        }

        // With many attributes on each it is those that are too many.
        let page = format!(
            "{before}{}{}",
            tags(" b c d e f g h i"),
            "<p>x".repeat(5000)
        );
        let cut = parse(&page);
        assert!(cut.cut());
        assert!(nodes(&cut) < MIN_TREE);
        let attributes = attributes(&cut);
        assert!(attributes > MIN_TREE && attributes <= MIN_TREE + 1000);

        let closed = "</b>".repeat(100);
        let list: Vec<String> = (0..300)
            .map(|n| format!("<li><b id=\"p{n}\" class=\"name\">Title<b> {n}</li>"))
            .collect();
        for whole in [
            format!("{before}{}{closed}{}<p>last", tags(""), "<p>x".repeat(5000)),
            format!("<ul>{}</ul>last", list.concat()),
            "<p>".repeat(5000),
            "<table><td>last".to_owned(),
            "x".to_owned(),
        ] {
            let document = parse(&whole);
            assert!(!document.cut(), "{} nodes", nodes(&document));
            assert_eq!(document.tree().html(), Html::parse_document(&whole).html());
        }
    }

    /// F147's bound as shipped: `Document::parse` stops the parse of a page
    /// that would take minutes at [`PARSE_BUDGET`], ten seconds, and keeps
    /// what came first. The tests that read deep pages whole give their
    /// parse all the time it takes instead, so that a slow runner cannot
    /// cut them; this one is the bound's. It takes about ten seconds.
    #[test]
    fn the_shipped_bound_stops_a_parse_at_ten_seconds() {
        assert_eq!(PARSE_BUDGET, Duration::from_secs(10));
        let loaded_from = Url::parse("https://shop.example/catalogue/list?page=2").unwrap();
        let deep = format!(
            "<title>Deep</title><p>first <a href=\"/first\">link</a></p>{}<p>last</p>",
            "<div>".repeat(400_000)
        );
        let started = Instant::now();
        let document = Document::parse(&deep, &loaded_from);
        let took = started.elapsed();
        assert!(document.cut());
        assert!(took >= PARSE_BUDGET, "{took:?}");
        assert!(took < PARSE_BUDGET * 6, "{took:?}");
        let page = document.page();
        assert_eq!(page.title, "Deep");
        assert_eq!(hrefs(&page), ["https://shop.example/first"]);
        assert!(!page.text.contains("last"));
    }
}
