//! Numbers that only their place on the page tells from others (F696): 10⁶
//! is no 106, and a half no 12. An exponent of digits and signs is written
//! with the superscripts of Unicode, a fraction with a `/`.

use std::collections::{HashMap, HashSet};

use ego_tree::NodeId;

use crate::dom::{Dropped, NodeRef, Step, as_element, as_text, walk};

/// The superscript of a digit or a sign.
const fn superscript(c: char) -> Option<char> {
    Some(match c {
        '0' => '⁰',
        '1' => '¹',
        '2' => '²',
        '3' => '³',
        '4' => '⁴',
        '5' => '⁵',
        '6' => '⁶',
        '7' => '⁷',
        '8' => '⁸',
        '9' => '⁹',
        '+' => '⁺',
        '-' | '\u{2212}' => '⁻',
        _ => return None,
    })
}

/// A text of digits and signs, raised.
pub(super) fn raise(text: &str) -> String {
    text.chars().map(|c| superscript(c).unwrap_or(c)).collect()
}

/// What is written around the nodes of a part of the page, and how.
#[derive(Debug, Default)]
pub(super) struct Scripts {
    /// The texts that are raised.
    pub(super) raised: HashSet<NodeId>,
    /// White space between the elements of a formula, which no browser shows.
    pub(super) unshown: HashSet<NodeId>,
    /// Where a fraction begins and ends: a number beside it is no part of it.
    pub(super) fractions: HashSet<NodeId>,
    /// What is written before a node, and after it.
    pub(super) before: HashMap<NodeId, &'static str>,
    pub(super) after: HashMap<NodeId, &'static str>,
}

/// Where an element stands beside others.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Place {
    #[default]
    InLine,
    /// The base of a formula's scripts.
    Base,
    /// The index of a formula.
    Index,
    /// A `<sup>`, a `<sub>`, or an exponent of a formula.
    Script,
}

/// An element that is open while the scripts are looked for.
#[derive(Default)]
struct Open {
    /// How many tokens with text it holds, itself counted.
    tokens: usize,
    /// The elements in it that are closed, two at most, with their tokens.
    parts: Vec<(NodeId, usize)>,
    /// How many elements in it were met.
    met: usize,
    /// Where it stands.
    place: Place,
    /// Whether it is a fraction or holds one.
    fraction: bool,
    /// Whether a fraction is all it holds.
    one_fraction: bool,
}

/// A `<sup>` or an exponent that may be raised.
struct Raising {
    script: NodeId,
    texts: Vec<NodeId>,
    /// White space alone.
    blanks: Vec<NodeId>,
    /// Whether digits and signs are all it holds.
    plain: bool,
}

fn name_of(node: NodeRef<'_>) -> &str {
    as_element(node).map_or("", scraper::node::Element::name)
}

fn parent_of(node: NodeRef<'_>) -> &str {
    node.parent().map_or("", name_of)
}

/// Whether an element is one of the formula's words: a number, a variable, an
/// operator, a text.
fn is_token(name: &str) -> bool {
    matches!(name, "mn" | "mi" | "mo" | "mtext" | "ms")
}

/// Whether an element is a base with what is raised or lowered beside it.
fn has_scripts(name: &str) -> bool {
    matches!(name, "msup" | "msub" | "msubsup")
}

/// Whether a `<sup>` is the upper half of a fraction written with a slash and
/// a `<sub>`: that is one as it stands.
fn is_over_a_slash(sup: NodeRef<'_>) -> bool {
    sup.next_sibling().is_some_and(|slash| {
        as_text(slash).is_some_and(|text| matches!(text.trim(), "/" | "\u{2044}" | "\u{2215}"))
            && slash
                .next_sibling()
                .is_some_and(|under| name_of(under) == "sub")
    })
}

/// Whether a fraction is written without its line: a binomial coefficient, no
/// division.
fn has_no_line(fraction: NodeRef<'_>) -> bool {
    as_element(fraction)
        .and_then(|element| element.attr("linethickness"))
        .is_some_and(|thickness| {
            let thickness = thickness.trim();
            let rest = thickness.trim_start_matches(['0', '.']);
            rest.len() < thickness.len() && !rest.starts_with(|c: char| c.is_ascii_digit())
        })
}

/// Finds the exponents and the fractions of a part of the page.
#[derive(Default)]
struct Finder {
    found: Scripts,
    open: Vec<Open>,
    /// How many scripts are open in one another: only the outermost is
    /// raised, and only when it holds no other and no fraction.
    depth: usize,
    raising: Option<Raising>,
    /// How many fractions and bases with scripts of a formula are open.
    formulas: usize,
}

impl Finder {
    fn text(&mut self, node: NodeRef<'_>, text: &str) {
        // A no-break space is a character of the formula.
        let blank = text.trim_ascii().is_empty();
        if let Some(raising) = self.raising.as_mut() {
            if blank {
                raising.blanks.push(node.id());
            } else {
                raising.texts.push(node.id());
                raising.plain &= text
                    .chars()
                    .all(|c| c.is_whitespace() || superscript(c).is_some());
            }
        }
        let parent = parent_of(node);
        if !blank && is_token(parent) {
            if let Some(token) = self.open.last_mut() {
                token.tokens = 1;
            }
        } else if blank
            && self.formulas > 0
            && (parent == "mfrac"
                || has_scripts(parent)
                || node.prev_sibling().is_none()
                || node.next_sibling().is_none())
        {
            self.found.unshown.insert(node.id());
        }
    }

    fn open(&mut self, node: NodeRef<'_>, name: &str) {
        let met = self.open.last_mut().map_or(0, |parent| {
            parent.met += 1;
            parent.met
        });
        let parent = parent_of(node);
        let place = match (parent, met) {
            ("msup", 2) | ("msubsup", 3) => Place::Script,
            _ if matches!(name, "sup" | "sub") => Place::Script,
            ("msup" | "msub" | "msubsup", 1) => Place::Base,
            ("msub" | "msubsup", 2) => Place::Index,
            _ => Place::InLine,
        };
        if name == "mfrac"
            && let Some(raising) = self.raising.as_mut()
        {
            raising.plain = false;
        }
        if place == Place::Script {
            self.depth += 1;
            if let Some(raising) = self.raising.as_mut() {
                raising.plain = false;
            } else if self.depth == 1 && name != "sub" {
                self.raising = Some(Raising {
                    script: node.id(),
                    texts: Vec::new(),
                    blanks: Vec::new(),
                    plain: name != "mfrac",
                });
            }
        }
        self.formulas += usize::from(name == "mfrac" || has_scripts(name));
        self.open.push(Open {
            place,
            ..Open::default()
        });
    }

    fn close(&mut self, node: NodeRef<'_>, name: &str) {
        let Some(mut closed) = self.open.pop() else {
            return;
        };
        self.formulas -= usize::from(name == "mfrac" || has_scripts(name));
        self.depth -= usize::from(closed.place == Place::Script);
        if let Some(done) = self
            .raising
            .take_if(|raising| raising.script == node.id())
            .filter(|done| done.plain && !done.texts.is_empty())
        {
            if name == "sup" && is_over_a_slash(node) {
                self.found.fractions.insert(node.id());
            } else {
                self.found.raised.extend(done.texts);
                if name != "sup" {
                    self.found.unshown.extend(done.blanks);
                }
            }
        }
        if name == "mfrac" && self.fraction(node, &closed) {
            (closed.fraction, closed.one_fraction) = (true, true);
        } else {
            closed.one_fraction &= closed.met == 1;
        }
        // A script with a fraction in it is one thing, and so is a fraction
        // with a script.
        let is_one = match closed.place {
            Place::InLine => false,
            Place::Base => closed.one_fraction,
            Place::Index | Place::Script => closed.fraction,
        };
        if is_one {
            self.found.before.insert(node.id(), "(");
            self.found.after.insert(node.id(), ")");
        }
        if let Some(parent) = self.open.last_mut() {
            parent.tokens += closed.tokens;
            parent.fraction |= closed.fraction;
            parent.one_fraction = closed.one_fraction;
            if parent.parts.len() < 2 {
                parent.parts.push((node.id(), closed.tokens));
            }
        }
    }

    /// Writes down how an `<mfrac>` of two parts is written. Returns whether
    /// it is a fraction.
    fn fraction(&mut self, node: NodeRef<'_>, closed: &Open) -> bool {
        let [(above, over), (below, under)] = closed.parts[..] else {
            return false;
        };
        if closed.met != 2 || over == 0 || under == 0 {
            return false;
        }
        self.found.fractions.insert(node.id());
        if has_no_line(node) {
            self.found.before.insert(below, " ");
            return true;
        }
        if over > 1 {
            self.found.before.insert(above, "(");
            self.found.after.insert(above, ")");
        }
        if under > 1 {
            self.found.after.insert(below, ")");
        }
        let slash = if under > 1 { "/(" } else { "/" };
        self.found.before.insert(below, slash);
        true
    }
}

/// Finds the exponents and the fractions under `root`, in one walk.
pub(super) fn scripts(root: NodeRef<'_>, dropped: &Dropped) -> Scripts {
    let mut finder = Finder::default();
    walk(root, dropped, |step| match step {
        Step::Open(node) => {
            if let Some(element) = as_element(node) {
                finder.open(node, element.name());
            } else if let Some(text) = as_text(node) {
                finder.text(node, text);
            }
        }
        Step::Close(node) => {
            if let Some(element) = as_element(node) {
                finder.close(node, element.name());
            }
        }
    });
    finder.found
}
