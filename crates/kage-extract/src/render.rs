//! The main content of a page as text and as markdown (spec §14).
//!
//! One walk writes either: the text a reader would copy out, one block
//! after another, or the same blocks in markdown with their headings,
//! lists, quotes, code, tables, links and images. Both come from the same
//! elements, so they never disagree about what the content is.
//!
//! Nothing here is recursive: every element that is a block or a mark of
//! its own has a frame on a stack, and a frame that closes hands what it
//! wrote to the one under it.
//!
//! The work and the output grow with the page, not with the square of its
//! depth (F173): an element that only holds blocks (a `div`, a paragraph)
//! writes them straight into the block that keeps them, so a block is
//! moved once however many such elements stand around it; and past
//! [`MAX_NESTING`] quotes, lists and tables in one another a further one is
//! written as the blocks it holds, so no line carries more than that many
//! prefixes and no block is copied more than that many times. Marks in one
//! another are written to the same depth.
//!
//! What is written has a limit ([`Limits`]). Past it nothing more is taken
//! from the page, what is open is closed, and the result says it was cut.

mod scripts;
mod spans;

use std::collections::HashSet;

use ego_tree::NodeId;
use kage_crawl::html::{MAX_ADDRESS, cut_to, names_no_page};
use url::Url;

use crate::content::{Content, data_tables};
use crate::dom::{
    Dropped, NodeRef, Step, as_element, as_text, heading_level, integer, is_block, naming, walk,
};
use crate::render::scripts::{raise, scripts};
use crate::render::spans::{Covered, Span};

/// How many quotes, lists, tables and terms in one another are written as
/// such, and how many inline marks and links. One deeper is written as the paragraphs it holds, in the innermost quote or
/// item that is: a markdown reader shows sixteen levels as well as it
/// shows a hundred, and a line of a page nested fifty thousand quotes deep
/// would otherwise carry fifty thousand `> `.
pub(crate) const MAX_NESTING: usize = 16;

/// The most columns a table is written with; the last holds the cells past
/// it.
pub(crate) const MAX_COLUMNS: usize = 1000;

/// The most headings listed.
pub(crate) const MAX_HEADINGS: usize = 5000;

/// The longest text of a listed heading, in bytes. The content holds the
/// whole of it.
pub(crate) const MAX_HEADING_TEXT: usize = 8 * 1024;

/// How much is written of a page's content.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// The most bytes written in one mode, the listed headings among them.
    pub(crate) written: usize,
    /// The most bytes the addresses of links and images hold together. A
    /// link past it is written as its text.
    pub(crate) addresses: usize,
    /// The most bytes the marks before the lines of quotes and lists hold
    /// together. A quote or an item past it is written without.
    pub(crate) marks: usize,
    /// The most empty cells written where a cell of a table spans columns or
    /// rows (F692). Past it a cell stands right after the one before it.
    pub(crate) empty_cells: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            written: 16 * 1024 * 1024,
            addresses: 8 * 1024 * 1024,
            marks: 8 * 1024 * 1024,
            empty_cells: 256 * 1024,
        }
    }
}

/// What is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Plain text: blocks with an empty line between them, the items of a
    /// list and the rows of a table one to a line.
    Text,
    /// Markdown.
    Markdown,
}

/// A heading of the content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Heading {
    /// 1 for `h1` to 6 for `h6`.
    pub(crate) level: u8,
    /// Its text.
    pub(crate) text: String,
    /// Its `id`, when it has one: the fragment that leads to it.
    pub(crate) id: Option<String>,
}

/// What was written of a page's content.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Rendered {
    /// The blocks, joined.
    pub(crate) text: String,
    /// The headings met, in order.
    pub(crate) headings: Vec<Heading>,
    /// Whether something was left out at a limit.
    pub(crate) cut: bool,
}

/// What an open element is to the writer.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Kind {
    /// Holds blocks; loose text in it is paragraphs.
    Container,
    /// One paragraph.
    Paragraph,
    /// A term of a definition list.
    Term,
    Heading(u8),
    Quote,
    /// Text as it is written, white space kept.
    Pre,
    List {
        ordered: bool,
    },
    Item,
    /// A table of data, with its rows as they close.
    Table,
    Row,
    Cell,
    /// Inline text that is marked on both sides in markdown.
    Marked(&'static str),
    Code,
    Link(Option<String>),
}

impl Kind {
    const fn is_inline(&self) -> bool {
        matches!(self, Self::Marked(_) | Self::Code | Self::Link(_))
    }

    /// Whether a frame of this kind keeps the blocks written in it. A
    /// container or a paragraph hands them on as they are, so it writes
    /// them straight into the frame that keeps them.
    const fn keeps_blocks(&self) -> bool {
        !self.is_inline() && !matches!(self, Self::Container | Self::Paragraph)
    }
}

/// The number a browser shows before an item of an ordered list (F693).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Number {
    Is(i64),
    /// This many above the count of the list's items: a `reversed` list that
    /// names no number counts down to 1, and how many items it has is known
    /// at its end.
    AboveCount(i64),
}

impl Number {
    const fn plus(self, step: i64) -> Self {
        match self {
            Self::Is(number) => Self::Is(number.saturating_add(step)),
            Self::AboveCount(number) => Self::AboveCount(number.saturating_add(step)),
        }
    }

    /// What stands before the item in markdown, which has numbers from 0 to
    /// nine digits; an item with another one has the mark of a list without
    /// numbers.
    fn marker(self, count: i64) -> String {
        let number = match self {
            Self::Is(number) => number,
            Self::AboveCount(number) => number.saturating_add(count),
        };
        if (0..=999_999_999).contains(&number) {
            format!("{number}. ")
        } else {
            "- ".to_owned()
        }
    }
}

#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)] // Five things a writer has to remember, none a state of another.
struct Frame {
    kind: Kind,
    /// Blocks that are finished.
    blocks: Vec<String>,
    /// The paragraph being written.
    inline: String,
    /// A space is owed before the next word.
    space_owed: bool,
    /// The text began with white space.
    led_by_space: bool,
    /// The last thing written was a line break.
    broke: bool,
    /// Items of a list, rows of a table.
    rows: Vec<Vec<String>>,
    /// Whether a row holds header cells.
    header: bool,
    /// How far a cell reaches.
    span: Span,
    /// The column after the last cell of a row, what that cell spans counted.
    column: usize,
    /// What the cells of a table cover of its next rows.
    covered: Covered,
    /// The number of an item, and of the next item of an ordered list.
    number: Number,
    /// How much further the next number of a list is: -1 in one that counts
    /// down.
    step: i64,
    /// How many items of a list were met.
    met: i64,
    /// The numbers of the items in `rows`.
    numbers: Vec<Number>,
    /// The language of a code block.
    language: Option<String>,
    id: Option<String>,
    /// Whether a paragraph that would read as the start of a markdown
    /// block gets its first characters escaped.
    guarded: bool,
    /// Whether it counts towards [`MAX_NESTING`].
    nests: bool,
    /// Whether it is nested past [`MAX_NESTING`] and written as a
    /// container.
    capped: bool,
}

impl Frame {
    fn new(kind: Kind, mode: Mode) -> Self {
        let guarded = mode == Mode::Markdown
            && matches!(
                kind,
                Kind::Container | Kind::Paragraph | Kind::Quote | Kind::Item
            );
        Self {
            kind,
            blocks: Vec::new(),
            inline: String::new(),
            space_owed: false,
            led_by_space: false,
            broke: false,
            rows: Vec::new(),
            header: false,
            span: Span::default(),
            column: 0,
            covered: Covered::default(),
            number: Number::Is(1),
            step: 1,
            met: 0,
            numbers: Vec::new(),
            language: None,
            id: None,
            guarded,
            nests: false,
            capped: false,
        }
    }

    const fn is_inline(&self) -> bool {
        self.kind.is_inline()
    }

    /// Appends inline text that is already written (words, a link).
    fn push(&mut self, written: &str, led: bool, trailed: bool) {
        if written.is_empty() {
            if led || trailed {
                if self.inline.is_empty() {
                    self.led_by_space = true;
                } else {
                    self.space_owed = true;
                }
            }
            return;
        }
        if self.inline.is_empty() {
            self.led_by_space = self.led_by_space || led || self.space_owed;
        } else if (self.space_owed || led) && !self.broke {
            self.inline.push(' ');
        }
        self.inline.push_str(written);
        self.space_owed = trailed;
        self.broke = false;
    }

    /// Ends the paragraph being written and returns it, when there is one.
    fn take_paragraph(&mut self) -> Option<String> {
        let paragraph = self.inline.trim();
        let taken = (!paragraph.is_empty()).then(|| {
            if self.guarded {
                guard_start(paragraph)
            } else {
                paragraph.to_owned()
            }
        });
        self.inline.clear();
        self.space_owed = false;
        self.broke = false;
        taken
    }
}

#[allow(clippy::struct_field_names)] // `open_*` are the frames open of a kind.
struct Writer<'a> {
    mode: Mode,
    /// Where an address written in the page leads.
    resolve: &'a dyn Fn(&str) -> Option<Url>,
    stack: Vec<Frame>,
    /// For every open element, whether it has a frame of its own.
    framed: Vec<bool>,
    headings: Vec<Heading>,
    /// Whether the open element keeps its white space.
    in_pre: bool,
    /// The kind of every open `table`: whether it is one of data.
    tables: Vec<bool>,
    /// The positions on the stack of the frames that keep blocks, the
    /// root's first: the last is where a block that ends goes.
    keepers: Vec<usize>,
    /// The positions of the open lists, rows and tables of data: where an
    /// item, a cell and a row go.
    open_lists: Vec<usize>,
    open_rows: Vec<usize>,
    open_tables: Vec<usize>,
    /// How many code spans and cells are open.
    open_code: usize,
    open_cells: usize,
    /// How many frames are open that count towards [`MAX_NESTING`], and how
    /// many past it.
    nesting: usize,
    capped: usize,
    /// How many headings, inline marks and links are open.
    open_headings: usize,
    open_marks: usize,
    open_links: usize,
    /// Whether the last thing written is a fraction.
    fraction_ended: bool,
    /// What of the page is no content.
    dropped: &'a Dropped,
    /// The tables that hold data.
    data_tables: HashSet<NodeId>,
    /// What may still be written.
    left: Limits,
    /// Whether something was left out at a limit.
    cut: bool,
}

/// Characters that would be read as markdown where they are text: the
/// marks, and an `&` that would read as an entity.
fn escape(text: &str, out: &mut String) {
    for (at, c) in text.char_indices() {
        let marked = matches!(
            c,
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '|' | '~'
        );
        if marked || (c == '&' && names_an_entity(&text[at + c.len_utf8()..])) {
            out.push('\\');
        }
        out.push(c);
    }
}

/// Whether what follows an `&` reads as the rest of a character
/// reference: a name or a number, then `;`.
fn names_an_entity(rest: &str) -> bool {
    let name = rest
        .strip_prefix("#x")
        .or_else(|| rest.strip_prefix("#X"))
        .or_else(|| rest.strip_prefix('#'))
        .unwrap_or(rest);
    let length = name
        .bytes()
        .take(33)
        .take_while(u8::is_ascii_alphanumeric)
        .count();
    (1..=32).contains(&length) && name.as_bytes().get(length) == Some(&b';')
}

/// An address as the destination of a markdown link or image: a
/// parenthesis or a backslash in it is escaped, so the destination ends
/// where the address does.
fn destination(address: &str) -> String {
    let mut out = String::with_capacity(address.len());
    for c in address.chars() {
        if matches!(c, '(' | ')' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A paragraph whose first characters would start a markdown block gets
/// them escaped, and so does every line a hard break starts in it: a line
/// after a break is read as the start of a block as well (`CommonMark` §5.3,
/// QA round three's extract-02).
fn guard_start(block: &str) -> String {
    let mut out = String::with_capacity(block.len() + 2);
    for (number, line) in block.split('\n').enumerate() {
        if number > 0 {
            out.push('\n');
        }
        guard_line(line, &mut out);
    }
    out
}

/// One line of [`guard_start`]: a heading's `#`s, an item's `-` or `+`, a
/// number and its `.` or `)`, a rule, or a setext underline of `=`, each
/// alone or followed by white space, gets its first mark escaped.
fn guard_line(line: &str, out: &mut String) {
    // A mark is one when the line ends after it or white space follows it.
    let ends_a_mark = |rest: &str| rest.is_empty() || rest.starts_with([' ', '\t']);
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    let numbered =
        digits > 0 && digits <= 9 && matches!(line[digits..].chars().next(), Some('.' | ')'));
    let hashes = line.bytes().take_while(|byte| *byte == b'#').count();
    let shown = line.trim_end();
    let marked = (hashes > 0 && ends_a_mark(&line[hashes..]))
        || line.starts_with("##")
        || (line.starts_with(['-', '+']) && ends_a_mark(&line[1..]))
        || line.starts_with("---")
        // A line of `-` alone underlines the line before it (setext, `CommonMark` §4.3), `--` too.
        || (!shown.is_empty() && shown.bytes().all(|byte| byte == b'-'))
        || (!shown.is_empty() && shown.bytes().all(|byte| byte == b'='));
    if marked {
        out.push('\\');
        out.push_str(line);
    } else if numbered {
        out.push_str(&line[..digits]);
        out.push('\\');
        out.push_str(&line[digits..]);
    } else {
        out.push_str(line);
    }
}

/// A heading's title whose last characters would read as the closing `#`s
/// of an ATX heading (`CommonMark` §4.2) gets the first of them escaped.
fn guard_heading_end(title: String) -> String {
    let kept = title.trim_end_matches('#');
    if kept.len() == title.len() || !(kept.is_empty() || kept.ends_with([' ', '\t'])) {
        return title;
    }
    format!("{kept}\\{}", &title[kept.len()..])
}

/// Whether an element is one the writer marks inline: emphasis, code, a
/// link.
fn is_inline_mark(name: &str) -> bool {
    matches!(
        name,
        "em" | "i"
            | "cite"
            | "dfn"
            | "var"
            | "strong"
            | "b"
            | "del"
            | "s"
            | "strike"
            | "code"
            | "kbd"
            | "samp"
            | "tt"
            | "a"
    )
}

/// The longest run of a character in a text.
fn longest_run(text: &str, of: char) -> usize {
    let (mut longest, mut run) = (0, 0);
    for c in text.chars() {
        run = if c == of { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    longest
}

/// A block with `first` before its first line and `rest` before the
/// others.
fn indent(block: &str, first: &str, rest: &str) -> String {
    let mut out = String::with_capacity(block.len() + first.len());
    for (number, line) in block.lines().enumerate() {
        if number > 0 {
            out.push('\n');
        }
        let prefix = if number == 0 { first } else { rest };
        if line.is_empty() {
            out.push_str(prefix.trim_end());
        } else {
            out.push_str(prefix);
            out.push_str(line);
        }
    }
    out
}

/// Whether an element's markup takes it off the page. One whose `visibility`
/// is hidden keeps its place there.
fn has_no_box(element: &scraper::node::Element) -> bool {
    element.attr("hidden").is_some()
        || element.attr("style").is_some_and(|style| {
            style
                .split(';')
                .filter_map(|declaration| declaration.split_once(':'))
                .any(|(property, value)| {
                    property.trim().eq_ignore_ascii_case("display")
                        && value
                            .split(['!', ' '])
                            .find(|word| !word.is_empty())
                            .is_some_and(|word| word.trim().eq_ignore_ascii_case("none"))
                })
        })
}

/// The elements of these names that stand right before what is open, `last`
/// the nearest, and are no content though the page shows them (a byline, what
/// is for sharing): a cell of a table has its column and an item its number
/// all the same.
fn left_out<'a>(
    last: Option<NodeRef<'a>>,
    dropped: &Dropped,
    names: &[&str],
) -> Vec<&'a scraper::node::Element> {
    let mut found = Vec::new();
    let mut at = last;
    while let Some(node) = at {
        if let Some(element) = as_element(node) {
            let is_one = names.contains(&element.name());
            if is_one && !dropped.contains(&node.id()) {
                break;
            }
            if is_one && !has_no_box(element) {
                found.push(element);
            }
        }
        at = node.prev_sibling();
    }
    found.reverse();
    found
}

/// The language a code block names: a `language-…` or `lang-…` class of
/// the element or of the `code` directly in it.
fn language_of(node: NodeRef<'_>) -> Option<String> {
    let named = |node: NodeRef<'_>| {
        naming(as_element(node)?, "class")?
            .split_ascii_whitespace()
            .find_map(|class| {
                class
                    .strip_prefix("language-")
                    .or_else(|| class.strip_prefix("lang-"))
            })
            .filter(|language| {
                !language.is_empty()
                    && language.len() <= 32
                    && language.chars().all(|c| {
                        c.is_ascii_alphanumeric() || matches!(c, '-' | '+' | '#' | '_' | '.')
                    })
            })
            .map(str::to_ascii_lowercase)
    };
    named(node).or_else(|| {
        node.children()
            .filter(|child| as_element(*child).is_some_and(|element| element.name() == "code"))
            .find_map(named)
    })
}

impl Writer<'_> {
    fn top(&mut self) -> Option<&mut Frame> {
        self.stack.last_mut()
    }

    /// The position of the innermost frame that holds blocks. Inline
    /// frames stand above it only while no block is in them, so this looks
    /// at a few frames at most.
    fn holder_at(&self) -> Option<usize> {
        self.stack.iter().rposition(|frame| !frame.is_inline())
    }

    /// The position of the frame that keeps what the frame at `at` writes:
    /// itself, or the innermost keeper under it.
    fn keeper_of(&self, at: usize) -> usize {
        let below = self.keepers.partition_point(|keeper| *keeper <= at);
        below
            .checked_sub(1)
            .and_then(|index| self.keepers.get(index))
            .copied()
            .unwrap_or(0)
    }

    /// Ends the paragraph the frame at `at` is writing, into the frame
    /// that keeps its blocks.
    fn flush_at(&mut self, at: usize) {
        let Some(paragraph) = self.stack.get_mut(at).and_then(Frame::take_paragraph) else {
            return;
        };
        let keeper = self.keeper_of(at);
        if let Some(frame) = self.stack.get_mut(keeper) {
            frame.blocks.push(paragraph);
        }
    }

    /// Counts what was written. At the limit nothing more is taken.
    fn count(&mut self, bytes: usize) {
        self.left.written = self.left.written.saturating_sub(bytes);
    }

    /// A block with `first` before its first line and `rest` before the
    /// others ([`indent`]), or as it is when that would be past their limit.
    fn indented(&mut self, block: String, first: &str, rest: &str) -> String {
        let adds = first.len() + rest.len() * block.lines().count().saturating_sub(1);
        let Some(left) = self.left.marks.checked_sub(adds) else {
            self.cut = true;
            return block;
        };
        self.left.marks = left;
        indent(&block, first, rest)
    }

    /// Puts a frame on the stack, and on the lists of what is open.
    fn push_frame(&mut self, frame: Frame) {
        let at = self.stack.len();
        if frame.kind.keeps_blocks() {
            self.keepers.push(at);
        }
        match frame.kind {
            Kind::List { .. } => self.open_lists.push(at),
            Kind::Row => self.open_rows.push(at),
            Kind::Table => self.open_tables.push(at),
            Kind::Code => self.open_code += 1,
            Kind::Cell => self.open_cells += 1,
            Kind::Heading(_) => self.open_headings += 1,
            _ => {}
        }
        if frame.nests {
            self.nesting += 1;
        }
        match frame.kind {
            Kind::Link(_) => self.open_links += 1,
            Kind::Marked(_) | Kind::Code => self.open_marks += 1,
            _ => {}
        }
        if frame.capped {
            self.capped += 1;
        }
        self.stack.push(frame);
    }

    /// Takes the top frame off the stack, and off the lists of what is
    /// open.
    fn pop_frame(&mut self) -> Option<Frame> {
        let frame = self.stack.pop()?;
        let at = self.stack.len();
        if self.keepers.last() == Some(&at) {
            self.keepers.pop();
        }
        match frame.kind {
            Kind::List { .. } => {
                self.open_lists.pop();
            }
            Kind::Row => {
                self.open_rows.pop();
            }
            Kind::Table => {
                self.open_tables.pop();
            }
            Kind::Code => self.open_code = self.open_code.saturating_sub(1),
            Kind::Cell => self.open_cells = self.open_cells.saturating_sub(1),
            Kind::Heading(_) => self.open_headings = self.open_headings.saturating_sub(1),
            _ => {}
        }
        if frame.nests {
            self.nesting = self.nesting.saturating_sub(1);
        }
        match frame.kind {
            Kind::Link(_) => self.open_links = self.open_links.saturating_sub(1),
            Kind::Marked(_) | Kind::Code => self.open_marks = self.open_marks.saturating_sub(1),
            _ => {}
        }
        if frame.capped {
            self.capped = self.capped.saturating_sub(1);
        }
        Some(frame)
    }

    /// Where an address in the page leads, when that is a web address.
    /// `None` in text, which says no addresses, and past the limits on
    /// them.
    fn address(&mut self, written: &str) -> Option<String> {
        if self.mode == Mode::Text || names_no_page(written) {
            return None;
        }
        if self.left.addresses == 0 {
            self.cut = true;
            return None;
        }
        let url =
            (self.resolve)(written.trim()).filter(|url| matches!(url.scheme(), "http" | "https"));
        let Some(url) = url else {
            self.left.addresses = self.left.addresses.saturating_sub(written.len());
            return None;
        };
        let address = String::from(url);
        let fits = address.len() <= self.left.addresses;
        // One that is left out counts as well.
        let read = address.len().max(written.len());
        self.left.addresses = self.left.addresses.saturating_sub(read);
        if !fits || address.len() > MAX_ADDRESS {
            self.cut = true;
            return None;
        }
        self.count(address.len());
        Some(address)
    }

    fn open(&mut self, node: NodeRef<'_>, element: &scraper::node::Element, blocky: bool) {
        let framed = self.begin(node, element, blocky);
        self.framed.push(framed);
    }

    /// Begins an element. Returns whether it got a frame of its own.
    fn begin(&mut self, node: NodeRef<'_>, element: &scraper::node::Element, blocky: bool) -> bool {
        let name = element.name();
        let mode = self.mode;
        if self.left.written == 0 {
            // At the limit nothing more is taken; what is open closes.
            self.cut = self.cut || (mode == Mode::Markdown && matches!(name, "img" | "hr"));
            return false;
        }
        if self.in_pre {
            // Inside text that keeps its white space nothing is a block:
            // a line break is one, everything else is its text.
            if name == "br"
                && let Some(top) = self.top()
            {
                top.inline.push('\n');
            }
            return false;
        }
        let in_data_table = self.tables.last().copied().unwrap_or(false);
        // Inside a code span what is inline is its text: a code span holds
        // no marks, links or code spans (`CommonMark` §6.1), and a span
        // written around every nested one would grow with the square of
        // the depth, its writing with the cube (QA round three's
        // extract-01). So is what is in more marks than are written.
        let around = if name == "a" {
            self.open_links
        } else {
            self.open_marks
        };
        if (self.open_code > 0 || around >= MAX_NESTING) && !blocky && is_inline_mark(name) {
            return false;
        }
        let kind = match name {
            "br" => {
                self.line_break();
                return false;
            }
            "hr" => {
                self.rule();
                return false;
            }
            "img" => {
                self.image(element);
                return false;
            }
            "p" | "summary" | "figcaption" | "caption" | "address" => Kind::Paragraph,
            "dt" => Kind::Term,
            "blockquote" => Kind::Quote,
            "pre" | "listing" | "xmp" | "plaintext" => Kind::Pre,
            "ul" | "menu" | "dir" => Kind::List { ordered: false },
            "ol" => Kind::List { ordered: true },
            "li" => Kind::Item,
            "table" => {
                let data = self.data_tables.contains(&node.id()) && self.nesting < MAX_NESTING;
                self.tables.push(data);
                if data { Kind::Table } else { Kind::Container }
            }
            "tr" if in_data_table => Kind::Row,
            "td" | "th" if in_data_table => Kind::Cell,
            // An inline element that holds blocks is a container: its
            // blocks cannot stand in a paragraph.
            _ if blocky && !is_block(name) => Kind::Container,
            "em" | "i" | "cite" | "dfn" | "var" => Kind::Marked("*"),
            "strong" | "b" => Kind::Marked("**"),
            "del" | "s" | "strike" => Kind::Marked("~~"),
            "code" | "kbd" | "samp" | "tt" => Kind::Code,
            "a" => Kind::Link(element.attr("href").and_then(|href| self.address(href))),
            _ => match heading_level(name) {
                Some(level) => Kind::Heading(level),
                None if is_block(name) => Kind::Container,
                // Inline text without a mark of its own is written into
                // whatever holds it.
                None => return false,
            },
        };
        // Past the nesting a writer keeps, what would copy the blocks it
        // holds is those blocks, and so is an item of a list that is.
        let nests = matches!(
            kind,
            Kind::Quote | Kind::List { .. } | Kind::Table | Kind::Term
        ) || (kind == Kind::Item && self.open_lists.is_empty());
        let capped = nests && self.nesting >= MAX_NESTING;
        // So is a heading in a heading, which is a part of the one around
        // it.
        let capped_heading = matches!(kind, Kind::Heading(_)) && self.open_headings > 0;
        let kind = if capped || capped_heading || (kind == Kind::Item && self.capped > 0) {
            Kind::Container
        } else {
            kind
        };
        let mut frame = Frame::new(kind, mode);
        frame.nests = nests && !capped;
        frame.capped = capped;
        if !frame.is_inline()
            && let Some(at) = self.stack.len().checked_sub(1)
            && self.stack.get(at).is_some_and(|top| !top.is_inline())
        {
            // A block begins: the paragraph being written in what holds it
            // ends.
            self.flush_at(at);
        }
        self.prepare(&mut frame, node, element);
        self.push_frame(frame);
        true
    }

    /// What a frame takes from its element, and from what is left out before
    /// it.
    fn prepare(&mut self, frame: &mut Frame, node: NodeRef<'_>, element: &scraper::node::Element) {
        match frame.kind {
            Kind::List { ordered: true } => {
                let reversed = element.attr("reversed").is_some();
                frame.step = if reversed { -1 } else { 1 };
                frame.number = match element.attr("start").and_then(integer) {
                    Some(start) => Number::Is(start),
                    None if reversed => Number::AboveCount(0),
                    None => Number::Is(1),
                };
            }
            Kind::Item => {
                for item in left_out(node.prev_sibling(), self.dropped, &["li"]) {
                    self.number_item(item);
                }
                frame.number = self.number_item(element);
            }
            Kind::Row => {
                let rows = left_out(node.prev_sibling(), self.dropped, &["tr"]).len();
                if let Some(table) = self.open_table() {
                    (0..rows).for_each(|_| table.covered.next_row());
                }
            }
            Kind::Heading(_) => frame.id = element.attr("id").map(str::to_owned),
            Kind::Cell => {
                if self.mode == Mode::Markdown {
                    for cell in left_out(node.prev_sibling(), self.dropped, &["td", "th"]) {
                        self.hand_to_row(String::new(), false, Span::of(cell));
                    }
                }
                frame.header = element.name() == "th";
                frame.span = Span::of(element);
            }
            Kind::Pre => {
                frame.language = language_of(node);
                self.in_pre = true;
            }
            _ => {}
        }
    }

    /// The number of an item that begins: its own `value`, else the next of
    /// its list, which goes on from it. An item that says nothing is not
    /// written, and has its number as in a browser.
    fn number_item(&mut self, item: &scraper::node::Element) -> Number {
        let own = item.attr("value").and_then(integer).map(Number::Is);
        let list = self.open_lists.last().copied();
        let Some(list) = list.and_then(|at| self.stack.get_mut(at)) else {
            return Number::Is(1);
        };
        let number = own.unwrap_or(list.number);
        list.number = number.plus(list.step);
        list.met += 1;
        number
    }

    /// An `<hr>`: what was being written ends, and markdown has a rule.
    fn rule(&mut self) {
        let Some(holder) = self.holder_at() else {
            return;
        };
        self.flush_at(holder);
        if self.mode == Mode::Markdown {
            let keeper = self.keeper_of(holder);
            if let Some(frame) = self.stack.get_mut(keeper) {
                frame.blocks.push("---".to_owned());
            }
        }
    }

    /// A `<br>`: a line break, and after a second one a new paragraph.
    fn line_break(&mut self) {
        let mode = self.mode;
        let Some(at) = self.stack.len().checked_sub(1) else {
            return;
        };
        let Some(top) = self.stack.get_mut(at) else {
            return;
        };
        if top.is_inline() || matches!(top.kind, Kind::Cell | Kind::Heading(_)) {
            top.space_owed = !top.inline.is_empty();
            return;
        }
        if top.broke {
            // The second break of a chain: what was written is a paragraph.
            self.flush_at(at);
            return;
        }
        if top.inline.trim().is_empty() {
            return;
        }
        let end = top.inline.trim_end().len();
        top.inline.truncate(end);
        top.inline
            .push_str(if mode == Mode::Markdown { "  \n" } else { "\n" });
        top.space_owed = false;
        top.broke = true;
    }

    fn image(&mut self, element: &scraper::node::Element) {
        if self.mode != Mode::Markdown {
            return;
        }
        let Some(src) = element.attr("src").and_then(|src| self.address(src)) else {
            return;
        };
        let alt = element
            .attr("alt")
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let mut written = String::from("![");
        escape(&alt, &mut written);
        written.push_str("](");
        written.push_str(&destination(&src));
        written.push(')');
        self.count(alt.len());
        if let Some(top) = self.top() {
            top.push(&written, false, false);
        }
    }

    fn text(&mut self, text: &str) {
        let (mode, in_pre, most) = (self.mode, self.in_pre, self.left.written);
        let in_code = self.open_code > 0;
        if in_pre {
            let kept = cut_to(text, most);
            self.cut = self.cut || kept.len() < text.len();
            self.count(text.len());
            if let Some(top) = self.top() {
                top.inline.push_str(kept);
            }
            return;
        }
        // A zero-width space is where a line may break, and a byte order
        // mark is nothing: neither is a character a reader sees.
        let seen: String;
        let text = if text.contains(['\u{200b}', '\u{feff}']) {
            seen = text.replace(['\u{200b}', '\u{feff}'], "");
            seen.as_str()
        } else {
            text
        };
        // A word right after a fraction is no part of it.
        let ended = std::mem::take(&mut self.fraction_ended);
        let led = text.starts_with(char::is_whitespace)
            || (ended && text.starts_with(char::is_alphanumeric));
        let trailed = text.ends_with(char::is_whitespace);
        let mut words = String::new();
        for word in text.split_whitespace() {
            if words.len() + word.len() > most {
                self.cut = true;
                self.count(usize::MAX);
                break;
            }
            if !words.is_empty() {
                words.push(' ');
            }
            if mode == Mode::Markdown && !in_code {
                escape(word, &mut words);
            } else {
                words.push_str(word);
            }
        }
        self.count(words.len());
        if let Some(top) = self.top() {
            top.push(&words, led, trailed);
        }
    }

    /// A fraction begins: a number right before it is no part of it, for
    /// three and a half are no 31/2.
    fn begin_fraction(&mut self) {
        let written = self
            .stack
            .iter()
            .rev()
            .find(|frame| !frame.inline.is_empty() || !frame.is_inline());
        let beside_a_word =
            written.is_some_and(|frame| frame.inline.ends_with(char::is_alphanumeric));
        if beside_a_word && let Some(top) = self.top() {
            top.space_owed = true;
        }
    }

    /// Hands a finished block to the frame that keeps the blocks of what
    /// is open.
    fn hand_on(&mut self, block: String) {
        if block.is_empty() {
            return;
        }
        let keeper = self.keepers.last().copied().unwrap_or(0);
        if let Some(frame) = self.stack.get_mut(keeper) {
            frame.blocks.push(block);
        }
    }

    /// Code as it stands in a markdown table's cell: a `|` in it would
    /// end the cell, in a code span too (GFM), so it is escaped there.
    fn in_cell(&self, code: &str) -> String {
        if self.open_cells > 0 {
            code.replace('|', "\\|")
        } else {
            code.to_owned()
        }
    }

    fn close(&mut self, node: NodeRef<'_>, element: &scraper::node::Element) {
        if !self.framed.pop().unwrap_or(false) {
            return;
        }
        match element.name() {
            "table" => {
                self.tables.pop();
            }
            "thead" | "tbody" | "tfoot" if self.tables.last() == Some(&true) => {
                if let Some(table) = self.open_table() {
                    table.covered.end_group();
                }
            }
            _ => {}
        }
        let Some(mut frame) = self.pop_frame() else {
            return;
        };
        let markdown = self.mode == Mode::Markdown;
        if frame.kind == (Kind::List { ordered: true }) {
            for _ in left_out(node.last_child(), self.dropped, &["li"]) {
                frame.met += 1;
            }
        }
        if frame.kind == Kind::Pre {
            self.in_pre = false;
            let code = frame.inline.trim_matches('\n').trim_end();
            if code.trim().is_empty() {
                return;
            }
            let block = if markdown {
                let fence = "`".repeat(longest_run(code, '`').max(2) + 1);
                format!(
                    "{fence}{}\n{}\n{fence}",
                    frame.language.as_deref().unwrap_or_default(),
                    self.in_cell(code)
                )
            } else {
                code.to_owned()
            };
            self.hand_on(block);
            return;
        }
        if frame.is_inline() {
            let inner = frame.inline.trim();
            let written = match (&frame.kind, markdown && !inner.is_empty()) {
                (Kind::Marked(mark), true) => format!("{mark}{inner}{mark}"),
                (Kind::Code, true) => {
                    let fence = "`".repeat(longest_run(inner, '`') + 1);
                    let pad = if inner.starts_with('`') || inner.ends_with('`') {
                        " "
                    } else {
                        ""
                    };
                    format!("{fence}{pad}{}{pad}{fence}", self.in_cell(inner))
                }
                (Kind::Link(Some(address)), true) => {
                    format!("[{inner}]({})", destination(address))
                }
                _ => inner.to_owned(),
            };
            // Its address was counted when it began, its text as it came.
            self.count(if matches!(frame.kind, Kind::Link(Some(_))) {
                4
            } else {
                written.len().saturating_sub(inner.len())
            });
            if let Some(top) = self.top() {
                // A `!` right before a link would make an image of it
                // (`CommonMark` §6.4, QA round three's extract-02).
                let joined = !(frame.led_by_space || top.space_owed || top.broke);
                if markdown && written.starts_with('[') && joined && top.inline.ends_with('!') {
                    top.inline.insert(top.inline.len() - 1, '\\');
                }
                top.push(&written, frame.led_by_space, frame.space_owed);
            }
            return;
        }
        // What the frame was writing ends: in itself when it keeps its
        // blocks, else in the frame that keeps them.
        if let Some(paragraph) = frame.take_paragraph() {
            if frame.kind.keeps_blocks() {
                frame.blocks.push(paragraph);
            } else {
                self.hand_on(paragraph);
            }
        }
        let block = self.finish(frame, markdown);
        self.hand_on(block);
    }

    /// The innermost table of data that is open.
    fn open_table(&mut self) -> Option<&mut Frame> {
        let at = self.open_tables.last().copied()?;
        self.stack.get_mut(at)
    }

    /// How many empty cells go between the `written` cells of the open row and
    /// the next one, which stands in the first column from `column` on that
    /// nothing above covers; and the column after it (F692). None in text,
    /// which has no columns.
    fn empty_cells(&mut self, written: usize, column: usize, span: Span) -> (usize, usize) {
        if self.mode == Mode::Text || (self.left.empty_cells == 0 && self.cut) {
            return (0, column);
        }
        let Some(table) = self.open_table() else {
            return (0, column);
        };
        let at = table.covered.free_column(column);
        let after = table.covered.write(at, span);
        let empty = at.saturating_sub(written);
        let Some(left) = self.left.empty_cells.checked_sub(empty) else {
            self.left.empty_cells = 0;
            self.cut = true;
            return (0, column);
        };
        self.left.empty_cells = left;
        (empty, after)
    }

    /// Hands a cell to the open row; gives it back when there is none.
    fn hand_to_row(&mut self, cell: String, header: bool, span: Span) -> Option<String> {
        let at = self.open_rows.last().copied();
        let Some((at, row)) = at.and_then(|at| Some((at, self.stack.get(at)?))) else {
            return Some(cell);
        };
        let (empty, after) = self.empty_cells(row.blocks.len(), row.column, span);
        let Some(row) = self.stack.get_mut(at) else {
            return Some(cell);
        };
        row.header = row.header || header;
        row.column = after;
        let cells = row.blocks.len() + empty;
        row.blocks.resize(cells, String::new());
        match row.blocks.last_mut() {
            Some(last) if cells >= MAX_COLUMNS => {
                if !last.is_empty() && !cell.is_empty() {
                    last.push(' ');
                }
                last.push_str(&cell);
            }
            _ => row.blocks.push(cell),
        }
        None
    }

    /// Lists a heading of the content.
    fn list_heading(&mut self, level: u8, title: &str, id: Option<String>) {
        if self.headings.len() >= MAX_HEADINGS {
            self.cut = true;
            return;
        }
        let text = cut_to(title, MAX_HEADING_TEXT).trim_end();
        self.cut = self.cut || title.len() > MAX_HEADING_TEXT;
        let id = id.filter(|id| !id.is_empty());
        self.count(text.len() + id.as_ref().map_or(0, String::len));
        self.headings.push(Heading {
            level,
            text: text.to_owned(),
            id,
        });
    }

    /// What a block that closed wrote. A block that hands itself to
    /// something other than its holder (an item to its list, a cell to its
    /// row, a row to its table) returns nothing.
    #[allow(clippy::too_many_lines)] // One arm for every kind of block.
    fn finish(&mut self, mut frame: Frame, markdown: bool) -> String {
        let joined = |blocks: &[String]| blocks.join("\n\n");
        match frame.kind {
            Kind::Container | Kind::Paragraph => {
                // A container wrote its blocks where they are kept as it
                // went.
                String::new()
            }
            Kind::Term => {
                let term = joined(&frame.blocks);
                if markdown && !term.is_empty() {
                    format!("**{term}**")
                } else {
                    term
                }
            }
            Kind::Heading(level) => {
                let title = frame.blocks.join(" ").replace('\n', " ");
                if title.is_empty() {
                    return title;
                }
                if markdown {
                    format!(
                        "{} {}",
                        "#".repeat(usize::from(level)),
                        guard_heading_end(title)
                    )
                } else {
                    self.list_heading(level, &title, frame.id.take());
                    title
                }
            }
            Kind::Quote => {
                let quoted = joined(&frame.blocks);
                if markdown {
                    self.indented(quoted, "> ", "> ")
                } else {
                    quoted
                }
            }
            Kind::List { ordered } => {
                let mut items = Vec::new();
                for (number, row) in frame.numbers.iter().zip(&frame.rows) {
                    if markdown {
                        let marker = if ordered {
                            number.marker(frame.met)
                        } else {
                            "- ".to_owned()
                        };
                        let rest = " ".repeat(marker.len());
                        items.push(self.indented(row.join("\n\n"), &marker, &rest));
                    } else {
                        items.push(row.join("\n"));
                    }
                }
                // Blocks that stood in the list outside any item.
                items.append(&mut frame.blocks);
                items.join("\n")
            }
            Kind::Item => {
                let blocks = std::mem::take(&mut frame.blocks);
                if blocks.is_empty() {
                    return String::new();
                }
                if let Some(list) = self
                    .open_lists
                    .last()
                    .copied()
                    .and_then(|at| self.stack.get_mut(at))
                {
                    list.rows.push(blocks);
                    list.numbers.push(frame.number);
                    return String::new();
                }
                // An item outside a list is a paragraph.
                joined(&blocks)
            }
            Kind::Cell => {
                let cell = frame.blocks.join(" ").replace('\n', " ");
                self.hand_to_row(cell, frame.header, frame.span)
                    .unwrap_or_default()
            }
            Kind::Row => {
                let cells = std::mem::take(&mut frame.blocks);
                if let Some(table) = self.open_table() {
                    table.covered.next_row();
                    if !cells.is_empty() {
                        table.rows.push(cells);
                    }
                    return String::new();
                }
                cells.join(" ")
            }
            Kind::Table => {
                let mut lines = Vec::new();
                let width = frame.rows.iter().map(Vec::len).max().unwrap_or(0);
                for (number, row) in frame.rows.iter().enumerate() {
                    if markdown {
                        let mut cells: Vec<&str> = row.iter().map(String::as_str).collect();
                        if number == 0 {
                            // The header is as wide as the widest row, so
                            // that no reader drops a cell; a shorter row
                            // stays short (GFM).
                            cells.resize(width, "");
                        }
                        lines.push(format!("| {} |", cells.join(" | ")));
                        if number == 0 {
                            lines.push(format!("|{}", " --- |".repeat(width)));
                        }
                    } else {
                        let cells: Vec<&str> = row
                            .iter()
                            .map(String::as_str)
                            .filter(|cell| !cell.is_empty())
                            .collect();
                        if !cells.is_empty() {
                            lines.push(cells.join(" "));
                        }
                    }
                }
                // A caption stands before its table.
                let caption = joined(&frame.blocks);
                let table = lines.join("\n");
                if caption.is_empty() || table.is_empty() {
                    format!("{caption}{table}")
                } else {
                    format!("{caption}\n\n{table}")
                }
            }
            Kind::Pre | Kind::Marked(_) | Kind::Code | Kind::Link(_) => String::new(),
        }
    }
}

/// The elements that are blocks or hold one.
fn blocky(root: NodeRef<'_>, dropped: &Dropped) -> HashSet<NodeId> {
    let mut found = HashSet::new();
    let mut open: Vec<bool> = vec![false];
    walk(root, dropped, |step| match step {
        Step::Open(node) => {
            if as_element(node).is_some() {
                open.push(false);
            }
        }
        Step::Close(node) => {
            let Some(element) = as_element(node) else {
                return;
            };
            let holds = open.pop().unwrap_or(false) || is_block(element.name());
            if holds {
                found.insert(node.id());
                if let Some(parent) = open.last_mut() {
                    *parent = true;
                }
            }
        }
    });
    found
}

/// Writes the content of a page in one mode. Addresses in it are resolved
/// against `base`.
#[cfg(test)]
pub(crate) fn render(content: &Content<'_>, base: &Url, mode: Mode) -> Rendered {
    render_with(
        content,
        &|href| base.join(href).ok(),
        mode,
        Limits::default(),
    )
}

/// Writes the content of a page in one mode. Addresses in it are resolved
/// by `resolve`: as the document resolves them, against its base and with
/// a query in its encoding (F161). No more is written than `limits` say.
pub(crate) fn render_with(
    content: &Content<'_>,
    resolve: &dyn Fn(&str) -> Option<Url>,
    mode: Mode,
    limits: Limits,
) -> Rendered {
    let mut writer = Writer {
        mode,
        resolve,
        stack: vec![Frame::new(Kind::Container, mode)],
        framed: Vec::new(),
        headings: Vec::new(),
        in_pre: false,
        tables: Vec::new(),
        // The root keeps what is written.
        keepers: vec![0],
        open_lists: Vec::new(),
        open_rows: Vec::new(),
        open_tables: Vec::new(),
        open_code: 0,
        open_cells: 0,
        nesting: 0,
        capped: 0,
        open_headings: 0,
        open_marks: 0,
        open_links: 0,
        fraction_ended: false,
        dropped: &content.dropped,
        data_tables: HashSet::new(),
        left: limits,
        cut: false,
    };
    for part in &content.parts {
        let blocky = blocky(*part, &content.dropped);
        writer.data_tables = data_tables(*part, &content.dropped);
        let scripts = scripts(*part, &content.dropped);
        walk(*part, &content.dropped, |step| match step {
            Step::Open(node) => {
                if let Some(element) = as_element(node) {
                    if let Some(written) = scripts.before.get(&node.id()) {
                        writer.text(written);
                    }
                    if scripts.fractions.contains(&node.id()) {
                        writer.begin_fraction();
                    }
                    writer.open(node, element, blocky.contains(&node.id()));
                } else if let Some(text) = as_text(node) {
                    if scripts.raised.contains(&node.id()) {
                        writer.text(&raise(text));
                    } else if !scripts.unshown.contains(&node.id()) {
                        writer.text(text);
                    }
                }
            }
            Step::Close(node) => {
                if let Some(element) = as_element(node) {
                    writer.close(node, element);
                    writer.fraction_ended |= scripts.fractions.contains(&node.id());
                    if let Some(written) = scripts.after.get(&node.id()) {
                        writer.text(written);
                    }
                }
            }
        });
        writer.flush_at(0);
    }
    let text = writer
        .stack
        .first()
        .map(|root| root.blocks.join("\n\n"))
        .unwrap_or_default();
    Rendered {
        text,
        headings: writer.headings,
        cut: writer.cut,
    }
}

#[cfg(test)]
mod tests;
