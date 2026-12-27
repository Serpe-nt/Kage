//! The writer of text and markdown, one kind of element at a time.

use scraper::Html;
use url::Url;

use super::{
    Limits, MAX_COLUMNS, MAX_HEADING_TEXT, MAX_HEADINGS, MAX_NESTING, Mode, Rendered,
    guard_heading_end, guard_start, indent, longest_run, render, render_with,
};
use crate::content::Content;
use crate::dom::unseen_in;

/// Everything in the markup, written in one mode.
fn write(markup: &str, mode: Mode) -> String {
    let html = Html::parse_document(&format!("<body>{markup}</body>"));
    let content = Content {
        parts: vec![html.tree.root()],
        dropped: unseen_in(html.tree.root()),
    };
    let base = Url::parse("https://docs.example/guide/page").unwrap();
    render(&content, &base, mode).text
}

/// Everything in the markup, with what is said about it, written within
/// `limits`.
fn within(markup: &str, mode: Mode, limits: Limits) -> Rendered {
    let html = Html::parse_document(&format!("<body>{markup}</body>"));
    let content = Content {
        parts: vec![html.tree.root()],
        dropped: unseen_in(html.tree.root()),
    };
    let base = Url::parse("https://docs.example/guide/page").unwrap();
    render_with(&content, &|href| base.join(href).ok(), mode, limits)
}

fn markdown(markup: &str) -> String {
    write(markup, Mode::Markdown)
}

fn text(markup: &str) -> String {
    write(markup, Mode::Text)
}

#[test]
fn blocks_are_paragraphs_with_an_empty_line_between_them() {
    let markup = "<h1>A  title</h1><p>First   paragraph,\n on two lines.</p>\
                  <div>Loose text.<p>Then a paragraph.</p>More loose text.</div>";
    let expected = "A title\n\nFirst paragraph, on two lines.\n\nLoose text.\n\nThen a \
                    paragraph.\n\nMore loose text.";
    assert_eq!(text(markup), expected);
    assert_eq!(markdown(markup), format!("# {expected}"));
    assert_eq!(text(""), "");
    assert_eq!(markdown("<p>  </p><div></div>"), "");
}

#[test]
fn headings_have_their_level_and_are_listed() {
    let markup = r#"<h2 id="one">One</h2><p>x</p><h3>Two <em>levels</em> down</h3><h6 id="">Six</h6><h4> </h4>"#;
    assert_eq!(
        markdown(markup),
        "## One\n\nx\n\n### Two *levels* down\n\n###### Six"
    );
    let html = Html::parse_document(&format!("<body>{markup}</body>"));
    let content = Content {
        parts: vec![html.tree.root()],
        dropped: unseen_in(html.tree.root()),
    };
    let base = Url::parse("https://docs.example/").unwrap();
    let rendered = render(&content, &base, Mode::Text);
    let listed: Vec<(u8, &str, Option<&str>)> = rendered
        .headings
        .iter()
        .map(|heading| (heading.level, heading.text.as_str(), heading.id.as_deref()))
        .collect();
    assert_eq!(
        listed,
        [
            (2, "One", Some("one")),
            (3, "Two levels down", None),
            (6, "Six", None)
        ]
    );
    // Markdown does not list them a second time.
    assert_eq!(render(&content, &base, Mode::Markdown).headings, Vec::new());
}

#[test]
fn inline_marks_keep_the_spaces_around_them() {
    let markup = "<p>A <b>bold</b> word, an<i> italic </i>one, <del>gone</del>, \
                  <code>code()</code> and <strong></strong>nothing.</p>";
    assert_eq!(
        markdown(markup),
        "A **bold** word, an *italic* one, ~~gone~~, `code()` and nothing."
    );
    assert_eq!(
        text(markup),
        "A bold word, an italic one, gone, code() and nothing."
    );
    // No space is invented where the page has none.
    assert_eq!(markdown("<p>un<b>bold</b>ed</p>"), "un**bold**ed");
    assert_eq!(
        text(r#"<p>see <a href="/x">the papers</a>, which</p>"#),
        "see the papers, which"
    );
    // Code keeps what would be a mark, and a backtick in it is fenced wider.
    assert_eq!(
        markdown("<p><code>a_b*c</code> and <code>a`b</code> and <code>`</code></p>"),
        "`a_b*c` and ``a`b`` and `` ` ``"
    );
    assert_eq!(
        markdown("<p>Stars * and _under_ and [brackets] and a|pipe and back\\slash.</p>"),
        "Stars \\* and \\_under\\_ and \\[brackets\\] and a\\|pipe and back\\\\slash."
    );
    // A mark nobody sees is not written: the anchor of a heading that
    // holds a zero-width space.
    assert_eq!(
        markdown("<h2>Section<a href=\"#section\">\u{200b}</a></h2>"),
        "## Section"
    );
}

#[test]
fn links_and_images_lead_to_absolute_addresses() {
    let markup = r##"<p><a href="../other#part">Relative</a>, <a href="https://else.example/">absolute</a>,
        <a href="javascript:void(0)">no address</a>, <a>no href</a>, <a href="#top"></a>
        <a href="/img"><img src="/pic.png" alt="A  picture"></a> <img src="data:image/gif;base64,AAAA" alt="inline">
        <img alt="no source"></p>"##;
    assert_eq!(
        markdown(markup),
        "[Relative](https://docs.example/other#part), [absolute](https://else.example/), no \
         address, no href, [![A picture](https://docs.example/pic.png)](https://docs.example/img)"
    );
    // A reader of the text sees the words of the links, and no picture.
    assert_eq!(text(markup), "Relative, absolute, no address, no href,");
}

#[test]
fn lists_are_numbered_and_nested() {
    let markup = "<ul><li>One</li><li>Two<ul><li>Two a</li><li>Two b</li></ul></li>\
                  <li><p>Three</p><p>with a second paragraph</p></li><li> </li></ul>\
                  <ol start=\"4\"><li>Four</li><li>Five</li></ol>";
    assert_eq!(
        markdown(markup),
        "- One\n- Two\n\n  - Two a\n  - Two b\n- Three\n\n  with a second paragraph\n\n4. \
         Four\n5. Five"
    );
    assert_eq!(
        text(markup),
        "One\nTwo\nTwo a\nTwo b\nThree\nwith a second paragraph\n\nFour\nFive"
    );
    // An item without a list is a paragraph.
    assert_eq!(markdown("<li>Alone</li>"), "Alone");
}

/// F693: an item has the number the page shows before it.
#[test]
fn an_ordered_list_has_the_numbers_of_the_page() {
    for (list, written) in [
        ("<ol start=5><li>a<li>b</ol>", "5. a\n6. b"),
        ("<ol><li value=10>a<li>b</ol>", "10. a\n11. b"),
        ("<ol><li>a<li value=7>b<li>c</ol>", "1. a\n7. b\n8. c"),
        ("<ol reversed><li>a<li>b<li>c</ol>", "3. a\n2. b\n1. c"),
        ("<ol reversed start=10><li>a<li>b</ol>", "10. a\n9. b"),
        // Its own number is counted down from; what is before it is not.
        (
            "<ol reversed><li>a<li value=9>b<li>c</ol>",
            "3. a\n9. b\n8. c",
        ),
        // The items of a list in it are not its own.
        (
            "<ol reversed><li>a<ol><li>x<li>y</ol><li>b</ol>",
            "2. a\n\n   1. x\n   2. y\n1. b",
        ),
        // An empty item has its number, a hidden one none.
        ("<ol><li>a<li><li>c</ol>", "1. a\n3. c"),
        ("<ol reversed><li>a<li><li>c</ol>", "3. a\n1. c"),
        ("<ol reversed><li>a<li hidden>b<li>c</ol>", "2. a\n1. c"),
        // Letters are numbers in markdown, and what is no number is nothing.
        ("<ol type=a><li>a<li value=x>b</ol>", "1. a\n2. b"),
        // Markdown has no number below zero or of ten digits.
        ("<ol start=-1><li>a<li>b<li>c</ol>", "- a\n0. b\n1. c"),
        (
            "<ol reversed start=1><li>a<li>b<li>c</ol>",
            "1. a\n0. b\n- c",
        ),
        ("<ol start=999999999><li>a<li>b</ol>", "999999999. a\n- b"),
        ("<ol start=9223372036854775807><li>a<li>b</ol>", "- a\n- b"),
        ("<ul><li value=4>a<li>b</ul>", "- a\n- b"),
    ] {
        assert_eq!(markdown(list), written, "{list}");
    }
    assert_eq!(text("<ol reversed><li>a<li>b</ol>"), "a\nb");
}

/// F696: an exponent and a fraction are not the digits they are made of.
#[test]
fn an_exponent_and_a_fraction_are_no_other_number() {
    for (markup, written) in [
        (
            "<p>10<sup>6</sup> m, 10<sup>-3</sup> s, 5&times;10<sup>\u{2212}12</sup>",
            "10⁶ m, 10⁻³ s, 5×10⁻¹²",
        ),
        ("<p>E = mc<sup>2</sup>. Ca<sup>2+</sup>", "E = mc². Ca²⁺"),
        // A footnote's bare number too, wherever its text stands.
        (
            "<p>So it is.<sup><span>12</span></sup> Then",
            "So it is.¹² Then",
        ),
        ("<p>a <sup>1</sup> b<sup> 2 </sup>c", "a ¹ b ² c"),
        ("<pre>10<sup>6</sup></pre>", "10⁶"),
        // Any other is written as it was, and so is every `sub`.
        (
            "<p>1<sup>st</sup>, x<sup>n+1</sup>, one.<sup>(3)</sup> two.<sup>1,2</sup>",
            "1st, xn+1, one.(3) two.1,2",
        ),
        (
            "<p>H<sub>2</sub>O, 2<sup>2<sup>3</sup></sup>, 2<sup>a<sub>1</sub></sup>",
            "H2O, 223, 2a1",
        ),
        ("<p>a<sup></sup><sup> </sup>b", "a b"),
        // A fraction written with a slash is one as it stands.
        (
            "<p><sup>1</sup>/<sub>2</sub> or 1<sup>3</sup>&frasl;<sub>4</sub> cups",
            "1/2 or 1 3\u{2044}4 cups",
        ),
    ] {
        assert_eq!(text(markup), written, "{markup}");
    }
    assert_eq!(
        markdown(
            "<h2>10<sup>6</sup></h2><p>So.<sup><a href='#n1'>1</a></sup> <b>x<sup>2</sup></b> <code>2<sup>8</sup></code>"
        ),
        "## 10⁶\n\nSo.[¹](https://docs.example/guide/page#n1) **x²** `2⁸`"
    );
}

/// F696: nor are they in a formula.
#[test]
fn a_formula_keeps_its_exponents_and_its_fractions() {
    for (markup, written) in [
        (
            "<p>x <math><mfrac><mn>1</mn><mn>2</mn></mfrac></math> y",
            "x 1/2 y",
        ),
        (
            "<p><math><mfrac><mrow><mi>a</mi><mo>+</mo><mi>b</mi></mrow><mn>10</mn></mfrac></math>",
            "(a+b)/10",
        ),
        (
            "<p><math><mfrac><mn>1</mn><mrow><mn>2</mn><mi>x</mi></mrow></mfrac></math>",
            "1/(2x)",
        ),
        (
            "<p><math><mfrac><mfrac><mn>1</mn><mn>2</mn></mfrac><mn>3</mn></mfrac></math>",
            "(1/2)/3",
        ),
        // A number or a letter beside a fraction is no part of it.
        (
            "<p><math><mn>3</mn><mfrac><mn>1</mn><mn>2</mn></mfrac><mi>x</mi><mo>=</mo><mfrac><mn>7</mn><mn>2</mn></mfrac><mo>.</mo></math>",
            "3 1/2 x=7/2.",
        ),
        (
            "<p><math><msup><mi>x</mi><mn>2</mn></msup><mo>+</mo><msup><mn>10</mn><mrow><mo>\u{2212}</mo><mn>3</mn></mrow></msup></math>",
            "x²+10⁻³",
        ),
        ("<p><math><msup><mi>x</mi><mi>n</mi></msup></math>", "xn"),
        // White space between the elements is none on the page.
        (
            "<p><math>\n<mfrac>\n <mrow>\n  <mn>1</mn>\n </mrow>\n <mn>2</mn>\n</mfrac>\n<mo>+</mo>\n\
             <msup>\n <mi>x</mi>\n <mrow>\n <mo>-</mo>\n <mn>2</mn>\n </mrow>\n</msup>\n</math>",
            "1/2 + x⁻²",
        ),
        // An exponent with a fraction in it, and a fraction with an exponent.
        (
            "<p><math><msup><mi>x</mi><mfrac><mn>1</mn><mn>2</mn></mfrac></msup></math>",
            "x(1/2)",
        ),
        (
            "<p><math><msup><mn>2</mn><mrow><mo>\u{2212}</mo><mfrac><mi>n</mi><mn>2</mn></mfrac></mrow></msup></math>",
            "2(\u{2212}n/2)",
        ),
        (
            "<p><math><msup><mfrac><mn>1</mn><mn>2</mn></mfrac><mn>2</mn></msup></math>",
            "(1/2)²",
        ),
        (
            "<p><math><msup><mrow><mstyle><mfrac><mn>1</mn><mn>2</mn></mfrac></mstyle></mrow><mn>2</mn></msup></math>",
            "(1/2)²",
        ),
        (
            "<p><math><msup><mrow><mo>(</mo><mfrac><mn>1</mn><mn>2</mn></mfrac><mo>)</mo></mrow><mn>2</mn></msup></math>",
            "(1/2)²",
        ),
        (
            "<p><math><msub><mi>x</mi><mfrac><mn>1</mn><mn>2</mn></mfrac></msub></math>",
            "x(1/2)",
        ),
        (
            "<p>e<sup><math><mfrac><mn>1</mn><mn>2</mn></mfrac></math></sup>",
            "e(1/2)",
        ),
        (
            "<p><math><msubsup><mi>x</mi><mn>1</mn><mn>2</mn></msubsup></math>",
            "x1²",
        ),
        // Without its line it is no division.
        (
            "<p><math><mo>(</mo><mfrac linethickness='0px'><mn>5</mn><mn>2</mn></mfrac><mo>)</mo></math>",
            "(5 2)",
        ),
        (
            "<p><math><mfrac linethickness='0.5px'><mn>5</mn><mn>2</mn></mfrac></math>",
            "5/2",
        ),
        (
            "<p>3<b><math><mfrac><mn>1</mn><mn>2</mn></mfrac></math></b>",
            "3 1/2",
        ),
        (
            "<p><math><mfrac><mrow><mn>5</mn><mtext>&nbsp;</mtext><mi>km</mi></mrow><mn>2</mn></mfrac></math>",
            "(5 km)/2",
        ),
        // One that is no fraction of two parts is its text.
        ("<p><math><mfrac><mn>1</mn></mfrac></math>", "1"),
        ("<p><math><mfrac><mn>1</mn><mn></mn></mfrac></math>", "1"),
        (
            "<p><math><mfrac><mn>1</mn><mn>2</mn><mn>3</mn></mfrac></math>",
            "123",
        ),
    ] {
        assert_eq!(text(markup), written, "{markup}");
    }
}

#[test]
fn quotes_code_and_rules() {
    let markup = "<blockquote><p>First line.</p><p>Second line.</p></blockquote><hr>\
                  <pre><code class=\"language-Rust\">fn main() {\n    let x = 1;\n}\n</code></pre>\
                  <pre>plain\n  kept</pre><pre> </pre>";
    assert_eq!(
        markdown(markup),
        "> First line.\n>\n> Second line.\n\n---\n\n```rust\nfn main() {\n    let x = 1;\n}\n```\n\n```\nplain\n  kept\n```"
    );
    assert_eq!(
        text(markup),
        "First line.\n\nSecond line.\n\nfn main() {\n    let x = 1;\n}\n\nplain\n  kept"
    );
    // Lines a page breaks with <br> inside marked-up code stay lines, and
    // a fence is longer than any run of backticks in the code.
    let lines = "<pre class=\"lang-toml\"><code><span>a = 1</span><br><span>b = \"```\"</span><br></code></pre>";
    assert_eq!(markdown(lines), "````toml\na = 1\nb = \"```\"\n````");
    assert_eq!(longest_run("a``b```c", '`'), 3);
    assert_eq!(indent("a\n\nb", "> ", "> "), "> a\n>\n> b");
}

#[test]
fn a_table_of_data_is_a_table_and_a_table_for_layout_is_its_cells() {
    let data = "<table><caption>Fees</caption><thead><tr><th>Kind</th><th>Fee</th></tr></thead>\
                <tbody><tr><td>Small</td><td>10 | 12</td></tr><tr><td>Large</td></tr></tbody></table>";
    assert_eq!(
        markdown(data),
        "Fees\n\n| Kind | Fee |\n| --- | --- |\n| Small | 10 \\| 12 |\n| Large |"
    );
    assert_eq!(text(data), "Fees\n\nKind Fee\nSmall 10 | 12\nLarge");
    // A table that lays a page out has no rows to speak of.
    let layout = "<table><tr><td><p>Left column.</p></td><td>Right column.</td></tr></table>";
    assert_eq!(markdown(layout), "Left column.\n\nRight column.");
    assert_eq!(text(layout), "Left column.\n\nRight column.");
}

#[test]
fn line_breaks_and_what_two_of_them_mean() {
    let markup =
        "<div>First line<br>second line<br><br>A new paragraph<br>  <br>\n<br>and a third</div>";
    assert_eq!(
        text(markup),
        "First line\nsecond line\n\nA new paragraph\n\nand a third"
    );
    assert_eq!(
        markdown(markup),
        "First line  \nsecond line\n\nA new paragraph\n\nand a third"
    );
    // A break in text without a mark of its own breaks the block it
    // stands in; in a heading or a link it is a space.
    assert_eq!(
        text("<table><tr><td><font>One<br><br>Two</font></td></tr></table>"),
        "One\n\nTwo"
    );
    assert_eq!(
        text(r#"<h2>One<br>line</h2><p><a href="/x">a<br>b</a></p>"#),
        "One line\n\na b"
    );
    assert_eq!(
        text("<p><br>Starts after a break</p>"),
        "Starts after a break"
    );
}

#[test]
fn terms_figures_and_inline_elements_that_hold_blocks() {
    let markup = r#"<dl><dt>Term</dt><dd>Its meaning.</dd></dl>
        <figure><img src="/a.png" alt="A"><figcaption>A caption.</figcaption></figure>
        <a href="/card"><div>A card</div><p>with text</p></a>
        <details><summary>More</summary><p>Hidden until opened.</p></details>"#;
    assert_eq!(
        markdown(markup),
        "**Term**\n\nIts meaning.\n\n![A](https://docs.example/a.png)\n\nA caption.\n\nA \
         card\n\nwith text\n\nMore\n\nHidden until opened."
    );
}

#[test]
fn what_would_start_a_markdown_block_is_escaped() {
    for (written, guarded) in [
        ("# not a heading", "\\# not a heading"),
        ("## nor this", "\\## nor this"),
        ("- not an item", "\\- not an item"),
        ("+ nor this", "\\+ nor this"),
        ("--- no rule", "\\--- no rule"),
        ("1. not a list", "1\\. not a list"),
        ("12) nor this", "12\\) nor this"),
        ("1984 was a year", "1984 was a year"),
        ("#hashtag", "#hashtag"),
        ("-5 degrees", "-5 degrees"),
        ("plain", "plain"),
    ] {
        assert_eq!(guard_start(written), guarded, "{written}");
    }
    assert_eq!(
        markdown("<p># heading?</p><div>1. first</div>"),
        "\\# heading?\n\n1\\. first"
    );
    // What a reader never sees is not written.
    assert_eq!(
        text(
            r#"<p>seen</p><p hidden>not</p><script>var x;</script><span aria-hidden="true">decoration</span>"#
        ),
        "seen"
    );
}

/// QA round two's http-07 (F173): quotes and lists nested in one another
/// past [`MAX_NESTING`] are written as the blocks they hold, so the
/// markdown of a page grows with the page and not with the square of its
/// depth, and its writing takes time in proportion.
#[test]
fn nesting_grows_the_markdown_linearly() {
    let nested = |kind: &str, depth: usize| {
        let (open, close) = match kind {
            "quote" => ("<blockquote>word ", "</blockquote>"),
            _ => ("<ul><li>word ", "</li></ul>"),
        };
        format!("{}bottom{}", open.repeat(depth), close.repeat(depth))
    };
    for kind in ["quote", "list"] {
        let page = nested(kind, 4_000);
        // The parse is html5ever's, bounded on its own (F147): the time
        // measured is the writing's.
        let html = Html::parse_document(&format!("<body>{page}</body>"));
        let content = Content {
            parts: vec![html.tree.root()],
            dropped: unseen_in(html.tree.root()),
        };
        let base = Url::parse("https://docs.example/guide/page").unwrap();
        let started = std::time::Instant::now();
        let written = render(&content, &base, Mode::Markdown).text;
        let plain = render(&content, &base, Mode::Text).text;
        // Every word is there, and no line carries more prefixes than
        // the writer nests.
        assert_eq!(written.matches("word").count(), 4_000, "{kind}");
        assert!(written.ends_with("bottom"), "{kind}");
        assert_eq!(plain.matches("word").count(), 4_000, "{kind}");
        let widest = written.lines().map(str::len).max().unwrap_or(0);
        assert!(widest <= 3 * MAX_NESTING + 8, "{kind}: {widest}");
        assert!(
            written.len() < 40 * page.len(),
            "{kind}: {} chars",
            written.len()
        );
        // Four thousand levels took 22 s on the finding's machine; the
        // writing takes tens of milliseconds.
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{kind}"
        );
    }
    // Up to the bound a quote is a quote and a list a list.
    let shallow = markdown(
        "<blockquote>a <blockquote>b <blockquote>c</blockquote></blockquote></blockquote>",
    );
    assert_eq!(shallow, "> a\n>\n> > b\n> >\n> > > c");
    let deepest = markdown(&nested("quote", MAX_NESTING + 2));
    let last = deepest.lines().last().unwrap_or_default();
    assert_eq!(last, format!("{}word bottom", "> ".repeat(MAX_NESTING)));
    let nested_list = markdown(&nested("list", MAX_NESTING + 2));
    let long: Vec<&str> = nested_list
        .lines()
        .filter(|line| line.len() > 2 * MAX_NESTING + 12)
        .collect();
    assert_eq!(long, Vec::<&str>::new(), "{nested_list}");
}

/// QA round one's extract-10 (F142): what the page says is what a markdown
/// reader shows: tildes that would open a fence or strike text through,
/// an `&` that would read as an entity, a parenthesis in an address and a
/// `|` in code in a table's cell are escaped.
#[test]
fn markdown_says_what_the_page_says() {
    assert_eq!(
        markdown("<p>~~~</p><p>after the tildes</p><p>~~not struck~~</p>"),
        "\\~\\~\\~\n\nafter the tildes\n\n\\~\\~not struck\\~\\~"
    );
    assert_eq!(
        markdown(
            "<p>&amp;amp; means an ampersand, &amp;#38; and &amp;#x26; too, &amp; alone, AT&amp;T</p>"
        ),
        r"\&amp; means an ampersand, \&#38; and \&#x26; too, & alone, AT&T"
    );
    assert_eq!(
        markdown(r#"<p><a href="/a)b">paren</a> <img src="/i(1).png" alt="i"></p>"#),
        r"[paren](https://docs.example/a\)b) ![i](https://docs.example/i\(1\).png)"
    );
    let table = "<table><thead><tr><th>a</th><th>b</th><th>c</th></tr></thead><tbody>\
                 <tr><td>1|2</td><td><code>x|y</code></td><td><pre>p|q</pre></td></tr></tbody></table>";
    assert_eq!(
        markdown(table),
        "| a | b | c |\n| --- | --- | --- |\n| 1\\|2 | `x\\|y` | ``` p\\|q ``` |"
    );
    // Outside a table, code keeps its `|`.
    assert_eq!(markdown("<p><code>x|y</code></p>"), "`x|y`");
}

/// QA round three's extract-01: a code span holds no code span, so nested
/// `<code>` elements are one span with their text, and the markdown grows
/// with the page, not with the square of its depth.
#[test]
fn nested_code_is_one_code_span() {
    assert_eq!(
        markdown("<p><code>a <code>b <code>c</code></code> d</code></p>"),
        "`a b c d`"
    );
    // What is inline in code is its text: marks and links are not written
    // where a reader would see them as characters.
    assert_eq!(
        markdown(r#"<p><code>x <b>y</b> <a href="/z">z</a> <kbd>k</kbd></code></p>"#),
        "`x y z k`"
    );
    // Code in a link or in a mark is still code.
    assert_eq!(
        markdown(r#"<p><a href="/z"><code>z</code></a> <b><code>y</code></b></p>"#),
        "[`z`](https://docs.example/z) **`y`**"
    );
    assert_eq!(text("<p><code>a <code>b</code> c</code></p>"), "a b c");
    let depth = 20_000;
    let page = format!(
        "<p>{}bottom{}</p>",
        "<code>w ".repeat(depth),
        "</code>".repeat(depth)
    );
    let html = Html::parse_document(&format!("<body>{page}</body>"));
    let content = Content {
        parts: vec![html.tree.root()],
        dropped: unseen_in(html.tree.root()),
    };
    let base = Url::parse("https://docs.example/guide/page").unwrap();
    let started = std::time::Instant::now();
    let written = render(&content, &base, Mode::Markdown).text;
    assert_eq!(written.matches('`').count(), 2);
    assert_eq!(written.matches('w').count(), depth);
    assert!(written.len() < page.len(), "{} chars", written.len());
    // Four thousand levels took 26 s in the finding, twenty thousand more
    // than half an hour.
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

/// QA round three's extract-02: what is text in the page is text in the
/// markdown also where a hard break starts a line, where a mark stands
/// alone, before a link, and at a heading's end.
#[test]
fn text_reads_as_text_after_a_break_alone_and_before_a_link() {
    for (written, guarded) in [
        ("#", r"\#"),
        ("-", r"\-"),
        ("+", r"\+"),
        ("###", r"\###"),
        ("=", r"\="),
        ("===", r"\==="),
        ("== ", r"\== "),
        ("#\tx", "\\#\tx"),
        (
            "a  \n- b  \n1. c  \n# d  \n===",
            "a  \n\\- b  \n1\\. c  \n\\# d  \n\\===",
        ),
        ("--", r"\--"),
        ("-- ", r"\-- "),
        ("=x", "=x"),
        ("-x", "-x"),
        ("--x", "--x"),
        ("+1", "+1"),
    ] {
        assert_eq!(guard_start(written), guarded, "{written:?}");
    }
    assert_eq!(
        markdown(r#"<p>Wow!<a href="/x">link</a> and wow! <a href="/y">spaced</a></p>"#),
        r"Wow\![link](https://docs.example/x) and wow! [spaced](https://docs.example/y)"
    );
    assert_eq!(markdown("<p>#</p><p>-</p><p>+</p>"), "\\#\n\n\\-\n\n\\+");
    assert_eq!(
        markdown("<p>Features:<br>- Waterproof<br>1. First</p>"),
        "Features:  \n\\- Waterproof  \n1\\. First"
    );
    assert_eq!(
        markdown("<p>Title<br># hash</p><p>Title two<br>===</p><p>Title four<br>-</p>"),
        "Title  \n\\# hash\n\nTitle two  \n\\===\n\nTitle four  \n\\-"
    );
    // Two dashes alone made a setext `<h2>` of the line before them (the
    // planner's review of extract-02).
    assert_eq!(markdown("<p>Title<br>--</p>"), "Title  \n\\--");
    assert_eq!(markdown("<h2>Section #</h2>"), r"## Section \#");
    assert_eq!(markdown("<h3>#</h3>"), r"### \#");
    assert_eq!(markdown("<h3>C#</h3>"), "### C#");
    assert_eq!(guard_heading_end("a ##".to_owned()), r"a \##");
    assert_eq!(guard_heading_end("plain".to_owned()), "plain");
    // Text keeps every character as it is.
    assert_eq!(text(r#"<p>Wow!<a href="/x">link</a></p>"#), "Wow!link");
}

#[test]
fn a_tables_short_rows_stay_short() {
    let table = "<table><tr><th>a</th></tr><tr><td>1</td><td>2</td><td>3</td></tr>\
                 <tr><td>4</td></tr><tr><td></td><td>5</td></tr></table>";
    assert_eq!(
        markdown(table),
        "| a |  |  |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n| 4 |\n|  | 5 |"
    );
    assert_eq!(text(table), "a\n1 2 3\n4\n5");
}

/// F692: a value stands under its own column, whatever spans before or above
/// it, and nothing is written for what a span covers past the last value.
#[test]
fn a_cell_that_spans_keeps_the_others_in_their_columns() {
    let head = "<tr><th>Item</th><th>Q1</th><th>Q2</th><th>Q3</th></tr>";
    let lines = "| Item | Q1 | Q2 | Q3 |\n| --- | --- | --- | --- |\n";
    for (rows, written) in [
        (
            "<tr><td rowspan='2'>Widget</td><td>10</td><td>11</td><td>12</td></tr>\
             <tr><td>13</td><td>14</td><td>15</td></tr><tr><td>Next</td><td>16</td></tr>",
            "| Widget | 10 | 11 | 12 |\n|  | 13 | 14 | 15 |\n| Next | 16 |",
        ),
        (
            "<tr><td>Gadget</td><td colspan='2'>Q1-and-Q2</td><td>Q3-value</td></tr>",
            "| Gadget | Q1-and-Q2 |  | Q3-value |",
        ),
        // Both at once, and one below the other.
        (
            "<tr><td>a</td><td rowspan=2 colspan=2>b</td><td>c</td></tr>\
             <tr><td rowspan=2>d</td><td>e</td></tr><tr><td>f</td></tr>",
            "| a | b |  | c |\n| d |  |  | e |\n|  | f |",
        ),
        // A row without cells is a row; a cell that spans to the end of its
        // group does not leave it, nor does any other.
        (
            "<tr><td rowspan=2>a</td><td>b</td></tr><tr></tr><tr><td>c</td></tr>",
            "| a | b |\n| c |",
        ),
        (
            "<tr><td rowspan=0>a</td><td>b</td></tr><tr><td>c</td></tr><tr><td>d</td></tr>\
             <tbody><tr><td rowspan=9>e</td><td>f</td></tr></tbody><tbody><tr><td>g</td></tr></tbody>",
            "| a | b |\n|  | c |\n|  | d |\n| e | f |\n| g |",
        ),
        // Past the last value a span writes nothing.
        ("<tr><td colspan=4>All year</td></tr>", "| All year |"),
        (
            "<tr><td colspan=0 rowspan=x>a</td><td colspan=-3>b</td></tr>",
            "| a | b |",
        ),
    ] {
        let markup = format!("<table>{head}{rows}</table>");
        assert_eq!(markdown(&markup), format!("{lines}{written}"), "{rows}");
        // The text has no columns, and says each value once.
        assert!(!text(&markup).contains("  "), "{rows}");
    }
    // A head of two rows, whose first cell reaches into the second.
    assert_eq!(
        markdown(
            "<table><thead><tr><th rowspan=2>Name</th><th colspan=2>Score</th></tr>\
             <tr><th>May</th><th>June</th></tr></thead><tr><td>Ann</td><td>1</td><td>2</td></tr></table>"
        ),
        "| Name | Score |  |\n| --- | --- | --- |\n|  | May | June |\n| Ann | 1 | 2 |"
    );
}

/// What the content leaves out though the page shows it keeps its place: the
/// values after a cell stay in their columns, the items after one keep their
/// numbers. What the markup hides has none.
#[test]
fn what_is_left_out_keeps_its_place() {
    let written = |markup: &str| {
        let html = Html::parse_document(&format!("<body>{markup}</body>"));
        let mut dropped = unseen_in(html.tree.root());
        dropped.extend(html.tree.nodes().filter_map(|node| {
            let byline = node.value().as_element()?.attr("class") == Some("author");
            byline.then(|| node.id())
        }));
        let content = Content {
            parts: vec![html.tree.root()],
            dropped,
        };
        let base = Url::parse("https://docs.example/").unwrap();
        render(&content, &base, Mode::Markdown).text
    };
    let head = "<tr><th>Title</th><th>By</th><th>Year</th></tr>";
    let lines = "| Title | By | Year |\n| --- | --- | --- |\n";
    for (rows, expected) in [
        (
            "<tr><td>Emma</td> <td class=author>Austen</td> <td>1815</td></tr>",
            "| Emma |  | 1815 |",
        ),
        (
            "<tr><td aria-hidden=true colspan=2>*</td><td>1815</td></tr>",
            "|  |  | 1815 |",
        ),
        (
            "<tr><td>Emma</td><td hidden>x</td><td style='color:red; display: none !important'>x</td><td>Austen</td></tr>",
            "| Emma | Austen |",
        ),
        // What is only invisible has its place.
        (
            "<tr><th style='visibility:hidden'>x</th><td>1</td><td>2</td></tr>",
            "|  | 1 | 2 |",
        ),
        (
            "<tr><td rowspan=2>a</td><td>b</td></tr><tr class=author><td>x</td></tr><tr><td>c</td></tr>",
            "| a | b |\n| c |",
        ),
    ] {
        let markup = format!("<table>{head}{rows}</table>");
        assert_eq!(written(&markup), format!("{lines}{expected}"), "{rows}");
    }
    for (list, expected) in [
        ("<ol><li>a<li class=author>b<li>c</ol>", "1. a\n3. c"),
        (
            "<ol reversed><li>a<li class=author>b<li>c<li class=author>d</ol>",
            "4. a\n2. c",
        ),
        (
            "<ol><li>a</li><li class=author>b</li><div></div><li>c</li></ol>",
            "1. a\n3. c",
        ),
        (
            "<ol><li class=author value=5>a<li>b<li hidden>c<li>d</ol>",
            "6. b\n7. d",
        ),
    ] {
        assert_eq!(written(list), expected, "{list}");
    }
}

/// The empty cells of a table are bounded: a span costs a page a few bytes,
/// whatever it says it covers.
#[test]
fn a_span_does_not_multiply_a_page() {
    let covered = format!(
        "<table><tr><th colspan=1000 rowspan=65534>a</th></tr>{}</table>",
        "<tr><td>b</td></tr>".repeat(5000)
    );
    let within = |markup: &str, empty_cells| {
        let limits = Limits {
            empty_cells,
            ..Limits::default()
        };
        within(markup, Mode::Markdown, limits)
    };
    let rendered = within(&covered, Limits::default().empty_cells);
    assert!(rendered.cut);
    assert!(rendered.text.len() < 1024 * 1024, "{}", rendered.text.len());
    assert_eq!(rendered.text.matches('b').count(), 5000);

    // Up to the limit cells stand where they belong; past it, one after the
    // other, and nothing is lost.
    let rows = "<table><tr><th>a</th><th>b</th><th>c</th></tr>\
                <tr><td colspan=2>d</td><td>e</td></tr><tr><td colspan=2>f</td><td>g</td></tr></table>";
    let head = "| a | b | c |\n| --- | --- | --- |";
    let whole = within(rows, 2);
    assert_eq!(whole.text, format!("{head}\n| d |  | e |\n| f |  | g |"));
    assert!(!whole.cut);
    let cut = within(rows, 1);
    assert_eq!(cut.text, format!("{head}\n| d |  | e |\n| f | g |"));
    assert!(cut.cut);

    // The last column holds what a span would put past it.
    let wide =
        markdown("<table><tr><th>a</th><th colspan=5000>b</th><th>c</th><th>d</th></tr></table>");
    let first = wide.lines().next().unwrap();
    assert_eq!(first.matches('|').count(), MAX_COLUMNS + 1);
    assert!(first.starts_with("| a | b |  |") && first.ends_with("|  | c d |"));
}

#[test]
fn a_tables_last_column_holds_the_cells_past_it() {
    let cells = |count: usize| "<td>x</td>".repeat(count);
    let table = |count| format!("<table><tr>{}</tr></table>", cells(count));
    let columns = |written: &str| {
        let header = written.lines().next().unwrap();
        (header.matches(" |").count(), header.matches('x').count())
    };
    assert_eq!(
        columns(&markdown(&table(MAX_COLUMNS))),
        (MAX_COLUMNS, MAX_COLUMNS)
    );
    let wider = markdown(&table(MAX_COLUMNS + 2));
    assert_eq!(columns(&wider), (MAX_COLUMNS, MAX_COLUMNS + 2));
    assert!(wider.lines().next().unwrap().ends_with("| x | x x x |"));
    // As text no cell says which column it is in.
    assert_eq!(
        text(&table(MAX_COLUMNS + 2)),
        ["x"; MAX_COLUMNS + 2].join(" ")
    );
}

#[test]
fn a_heading_in_a_heading_is_a_part_of_it() {
    let markup = "<h1>One <div><h2>two</h2></div> three</h1><h3>Four</h3>";
    assert_eq!(markdown(markup), "# One two three\n\n### Four");
    let written = within(markup, Mode::Text, Limits::default());
    assert_eq!(written.text, "One two three\n\nFour");
    let listed: Vec<(u8, &str)> = written
        .headings
        .iter()
        .map(|heading| (heading.level, heading.text.as_str()))
        .collect();
    assert_eq!(listed, [(1, "One two three"), (3, "Four")]);
    assert!(!written.cut);
}

#[test]
fn the_list_of_headings_has_a_limit_and_the_text_keeps_them() {
    let of = |markup: &str| within(markup, Mode::Text, Limits::default());
    let all = of(&"<h2>h</h2>".repeat(MAX_HEADINGS));
    assert_eq!((all.headings.len(), all.cut), (MAX_HEADINGS, false));
    let more = of(&"<h2>h</h2>".repeat(MAX_HEADINGS + 1));
    assert_eq!((more.headings.len(), more.cut), (MAX_HEADINGS, true));
    assert_eq!(more.text.matches('h').count(), MAX_HEADINGS + 1);

    let fits = of(&format!("<h2>{}</h2>", "h".repeat(MAX_HEADING_TEXT)));
    assert_eq!(
        (fits.headings[0].text.len(), fits.cut),
        (MAX_HEADING_TEXT, false)
    );
    let long = of(&format!("<h2>{}</h2>", "h".repeat(MAX_HEADING_TEXT + 1)));
    assert_eq!(
        (long.headings[0].text.len(), long.cut),
        (MAX_HEADING_TEXT, true)
    );
    assert_eq!(long.text.len(), MAX_HEADING_TEXT + 1);
}

#[test]
fn a_link_past_the_limit_on_addresses_is_its_text() {
    let markup = "<p><a href=\"/a\">one</a> <a href=\"/b\">two</a> <img src=\"/c\" alt=\"three\">\
                  <a href=\"/d\">four</a></p>";
    let one = "https://docs.example/a".len();
    let of = |addresses| {
        within(
            markup,
            Mode::Markdown,
            Limits {
                addresses,
                ..Limits::default()
            },
        )
    };
    let two = of(2 * one);
    assert_eq!(
        two.text,
        "[one](https://docs.example/a) [two](https://docs.example/b) four"
    );
    assert!(two.cut);
    let all = of(4 * one);
    assert!(all.text.ends_with("[four](https://docs.example/d)"));
    assert!(!all.cut);
    // An address that is too long is none, and one that is no web address
    // counts for nothing.
    let long = format!(
        "<p><a href=\"/{}\">long</a> <a href=\"mailto:a@b.example\">mail</a></p>",
        "a".repeat(super::MAX_ADDRESS)
    );
    let long = within(&long, Mode::Markdown, Limits::default());
    assert_eq!((long.text.as_str(), long.cut), ("long mail", true));
    let mail = "<a href=\"mailto:a@b.example\">mail</a>";
    assert!(!within(mail, Mode::Markdown, Limits::default()).cut);
}

#[test]
fn what_is_written_stops_at_its_limit_and_what_is_open_closes() {
    let of = |markup: &str, mode, written| {
        within(
            markup,
            mode,
            Limits {
                written,
                ..Limits::default()
            },
        )
    };
    let list = "<ul><li>one two</li><li><b>three four</b></li></ul><p>five</p>";
    let whole = of(list, Mode::Markdown, 100);
    assert_eq!(whole.text, "- one two\n- **three four**\n\nfive");
    assert!(!whole.cut);
    let part = of(list, Mode::Markdown, 14);
    assert_eq!(part.text, "- one two\n- **three**");
    assert!(part.cut);
    let text = of(list, Mode::Text, 12);
    assert_eq!((text.text.as_str(), text.cut), ("one two\nthree", true));
    // Code stops at a character and keeps its fence.
    let code = of("<pre>a\u{e9}b</pre><h1>h</h1>", Mode::Markdown, 2);
    assert_eq!((code.text.as_str(), code.cut), ("```\na\n```", true));
    // Lines that would be past it with their marks are written without.
    let quote = |marks| {
        within(
            "<blockquote>a<br>b</blockquote><p>c</p>",
            Mode::Markdown,
            Limits {
                marks,
                ..Limits::default()
            },
        )
    };
    let marked = quote(4);
    assert_eq!(
        (marked.text.as_str(), marked.cut),
        ("> a  \n> b\n\nc", false)
    );
    let bare = quote(3);
    assert_eq!((bare.text.as_str(), bare.cut), ("a  \nb\n\nc", true));
    // The marks of what is written count as well.
    let marks = of("<b>a</b> <b>b</b> <b>c</b>", Mode::Markdown, 10);
    assert_eq!((marks.text.as_str(), marks.cut), ("**a** **b**", true));
    // What fills it to the last byte is whole; an image after it is not.
    assert!(!of("<p>ab</p><p></p>", Mode::Markdown, 2).cut);
    assert!(of("<p>ab</p><img src=\"/c\">", Mode::Markdown, 2).cut);
    // Nothing but white space is not something left out.
    assert!(!of("<p>ab</p> <p> </p>", Mode::Text, 2).cut);
}

#[test]
fn marks_and_tables_are_written_as_deep_as_lists_are() {
    let nested = |open: &str, inner: &str, close: &str, depth: usize| {
        format!("{}{inner}{}", open.repeat(depth), close.repeat(depth))
    };
    let marks = |depth| markdown(&nested("<del>", "x", "</del>", depth));
    let written = nested("~~", "x", "~~", MAX_NESTING);
    assert_eq!(marks(MAX_NESTING), written);
    assert_eq!(marks(MAX_NESTING + 1), written);
    // What follows them is marked again.
    let after = format!(
        "{} <b>y</b>",
        nested("<del>", "x", "</del>", MAX_NESTING + 1)
    );
    assert_eq!(markdown(&after), format!("{written} **y**"));

    // A link in them keeps its address.
    let link = nested("<del>", "<a href=\"/a\">x</a>", "</del>", MAX_NESTING + 1);
    assert!(markdown(&link).contains("[x](https://docs.example/a)"));

    let tables = |depth| markdown(&nested("<table><tr><th>", "x", "</th></tr></table>", depth));
    assert_eq!(tables(2).matches("---").count(), 2);
    assert_eq!(tables(MAX_NESTING).matches("---").count(), MAX_NESTING);
    assert_eq!(tables(MAX_NESTING + 1), tables(MAX_NESTING));

    let terms = |depth| markdown(&nested("<dt><section>", "x", "</section></dt>", depth));
    assert_eq!(terms(MAX_NESTING).matches("**").count(), 2 * MAX_NESTING);
    assert_eq!(terms(MAX_NESTING + 1), terms(MAX_NESTING));
}
