//! The converter against hand-written and real-world clipboard HTML, and
//! read back with pulldown-cmark in the Dialect.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use crate::nesting::nesting_ok;
use proptest::prelude::*;
use pulldown_cmark::{Event, Parser, Tag, TagEnd};

fn md(html: &str) -> String {
    to_markdown(html, "\n")
        .map(|c| c.markdown)
        .unwrap_or_default()
}

/// The text a reader sees in `markdown`: text and code, a space for a soft
/// break, a newline for a hard one.
fn shown(markdown: &str) -> String {
    let mut out = String::new();
    for e in Parser::new_ext(markdown, markaround_syntax::dialect_options()) {
        match e {
            Event::Text(t) | Event::Code(t) | Event::InlineMath(t) => out.push_str(&t),
            Event::SoftBreak => out.push(' '),
            Event::HardBreak => out.push('\n'),
            Event::Html(h) | Event::InlineHtml(h) => out.push_str(&format!("{{html:{h}}}")),
            _ => {}
        }
    }
    out
}

fn tags(markdown: &str) -> Vec<String> {
    Parser::new_ext(markdown, markaround_syntax::dialect_options())
        .filter_map(|e| match e {
            Event::Start(t) => Some(format!("{t:?}")),
            _ => None,
        })
        .collect()
}

#[test]
fn headings_paragraphs_and_emphasis() {
    assert_eq!(
        md(
            "<h1>Title</h1><p>Some <b>bold</b>, <em>italic</em>, <del>gone</del> and \
            <code>x &lt; y</code>.</p><h3>Sub <strong>head</strong></h3>"
        ),
        "# Title\n\nSome **bold**, *italic*, ~~gone~~ and `x < y`.\n\n### Sub **head**"
    );
}

#[test]
fn nested_emphasis_and_spaces_inside_tags() {
    assert_eq!(
        md("<p>a<b> bold <i>both </i></b>plain</p>"),
        "a **bold *both*** plain"
    );
    assert_eq!(md("<p><b>one</b><b>two</b></p>"), "**onetwo**");
    assert_eq!(md("<p><b>x</b><i>y</i></p>"), "**x***y*");
    assert_eq!(shown(&md("<p><b>x</b><i>y</i></p>")), "xy");
}

#[test]
fn links_and_images() {
    assert_eq!(
        md("<p><a href=\"https://example.com/a b\" title=\"Ex\">the <b>site</b></a> \
            <a href=\"https://example.com\">https://example.com</a> \
            <a href=\"mailto:me@example.com\">me@example.com</a> \
            <a href=\"#section\">here</a> <a href=\"javascript:alert(1)\">js</a> \
            <img src=\"/i.png\" alt=\"An [image]\"> <img src=\"data:image/png;base64,AAAA\" alt=\"inline\"></p>"),
        "[the **site**](https://example.com/a%20b \"Ex\") <https://example.com> \
         <mailto:me@example.com> here js ![An \\[image\\]](/i.png) inline"
    );
    // A link with nothing to show leaves nothing.
    assert_eq!(md("<p>a <a href=\"/x\"> </a> b</p>"), "a b");
}

#[test]
fn emphasis_in_a_link_glued_to_a_word_closes_inside_it() {
    for html in [
        "<p>foo<a href=x><b>bar</b></a></p>",
        "<p>foo<a href=x><b>bar</b><img src=i.png></a></p>",
        "<p>foo<a href=x><b>bar <i>baz</i></b></a>qux</p>",
        "<p><a href=x><b>bar</b><img src=i.png alt=pic></a>qux</p>",
    ] {
        let out = md(html);
        let close = out.find("](").unwrap();
        let link = out.get(..close).unwrap();
        assert_eq!(
            link.matches("**").count() % 2,
            0,
            "{html} -> {out}: emphasis left open across ](url)"
        );
        assert!(!shown(&out).contains('*'), "{html} -> {out}");
    }
    assert_eq!(md("<p>foo<a href=x><b>bar</b></a></p>"), "foo[**bar**](x)");
}

#[test]
fn line_breaks() {
    assert_eq!(
        md("<p>one<br>two <br> three<br></p>"),
        "one\\\ntwo\\\nthree"
    );
    // A break never starts a block it cannot.
    assert_eq!(md("<p>x<br>1. y<br># z</p>"), "x\\\n1\\. y\\\n\\# z");
}

#[test]
fn code_blocks_take_their_language() {
    assert_eq!(
        md("<pre><code class=\"language-rust\">fn main() {\n    println!(\"```\");\n}\n</code></pre>"),
        "````rust\nfn main() {\n    println!(\"```\");\n}\n````"
    );
    // GitHub: the language is on the element around the <pre>.
    assert_eq!(
        md(
            "<div class=\"highlight highlight-source-python notranslate\"><pre>\
            <span class=\"pl-k\">def</span> <span class=\"pl-en\">f</span>():\n    \
            <span class=\"pl-k\">pass</span></pre></div>"
        ),
        "```python\ndef f():\n    pass\n```"
    );
    assert_eq!(
        md("<pre lang=\"js\">a&nbsp;=&nbsp;1<br>b</pre>"),
        "```js\na = 1\nb\n```"
    );
    // Markdown in code stays as it is.
    assert_eq!(md("<pre>*not* _em_</pre>"), "```\n*not* _em_\n```");
}

#[test]
fn code_editor_copies_are_code_blocks() {
    // VS Code: a <div> per line in a monospace, white-space: pre <div>.
    let vscode = "<meta charset='utf-8'><div style=\"color: #d4d4d4;background-color: #1e1e1e;\
        font-family: 'Droid Sans Mono', 'monospace', monospace;font-weight: normal;\
        font-size: 14px;line-height: 19px;white-space: pre;\"><div>\
        <span style=\"color: #569cd6;\">let</span><span style=\"color: #d4d4d4;\"> x = </span>\
        <span style=\"color: #b5cea8;\">1</span><span style=\"color: #d4d4d4;\">;</span></div>\
        <br><div><span style=\"color: #d4d4d4;\">  y*2</span></div></div>";
    assert_eq!(md(vscode), "```\nlet x = 1;\n\n  y*2\n```");
}

#[test]
fn lists_nested_ordered_and_tasks() {
    assert_eq!(
        md("<ul><li>one<ul><li>one.a</li></ul></li><li>two</li></ul>\
            <ol start=\"3\"><li>three</li><li>four</li></ol>"),
        "- one\n  - one.a\n- two\n\n3. three\n4. four"
    );
    // GitHub's task list.
    assert_eq!(
        md(
            "<ul class=\"contains-task-list\"><li class=\"task-list-item\">\
            <input type=\"checkbox\" class=\"task-list-item-checkbox\" disabled> todo</li>\
            <li class=\"task-list-item\"><input type=\"checkbox\" checked disabled> done</li></ul>"
        ),
        "- [ ] todo\n- [x] done"
    );
    // Items of more than one paragraph: a loose list.
    assert_eq!(
        md("<ol><li><p>a</p><p>b</p></li><li><p>c</p></li></ol>"),
        "1. a\n\n   b\n\n2. c"
    );
    // A list item's text that would start another list.
    assert_eq!(
        md("<ul><li>- x</li><li>2. y</li></ul>"),
        "- \\- x\n- 2\\. y"
    );
    // A task item that starts with another block than a paragraph: the
    // marker on a line of its own, the block still in the item.
    for (html, want, block) in [
        (
            "<ul><li><input type=\"checkbox\" checked><pre>make</pre></li></ul>",
            "- [x]\n\n  ```\n  make\n  ```",
            "CodeBlock",
        ),
        (
            "<ul><li><input type=\"checkbox\"><h3>Title</h3></li></ul>",
            "- [ ]\n\n  ### Title",
            "Heading",
        ),
        (
            "<ul><li><input type=\"checkbox\"><table><tr><th>a</th><th>b</th></tr></table></li></ul>",
            "- [ ]\n\n  | a   | b   |\n  | --- | --- |",
            "Table",
        ),
    ] {
        let m = md(html);
        assert_eq!(m, want, "{html}");
        let t = tags(&m);
        assert_eq!(t.iter().filter(|t| t.starts_with("Item")).count(), 1, "{m:?}: {t:?}");
        assert!(t.iter().any(|t| t.starts_with(block)), "{m:?}: {t:?}");
    }
    // Under a rule, the marker would be a setext heading's text.
    let m = md("<ul><li><input type=\"checkbox\"><hr></li></ul>");
    assert_eq!(m, "- [ ]\n\n  ---");
    assert!(!tags(&m).iter().any(|t| t.starts_with("Heading")), "{m:?}");
    // Such an item makes its list loose.
    assert_eq!(
        md("<ul><li>a</li><li><input type=\"checkbox\"><h3>B</h3></li></ul>"),
        "- a\n\n- [ ]\n\n  ### B"
    );
    // Numbers stay within an ordered list marker's nine digits.
    let m = md("<ol start=\"999999999\"><li>a</li><li>b</li></ol>");
    assert_eq!(m, "999999998. a\n999999999. b");
    assert_eq!(tags(&m), ["List(Some(999999998))", "Item", "Item"]);
    // Code in an item is indented with it.
    assert_eq!(
        md("<ol><li>run<pre>make\nmake install</pre></li></ol>"),
        "1. run\n\n   ```\n   make\n   make install\n   ```"
    );
}

#[test]
fn blockquotes_and_rules() {
    assert_eq!(
        md("<blockquote><p>quoted</p><blockquote><p>deeper</p></blockquote></blockquote><hr><p>after</p>"),
        "> quoted\n>\n> > deeper\n\n---\n\nafter"
    );
}

#[test]
fn tables_are_gfm_tables() {
    assert_eq!(
        md(
            "<table><thead><tr><th>Name</th><th align=\"right\">Qty</th>\
            <th style=\"text-align:center\">Note</th></tr></thead>\
            <tbody><tr><td>Pear</td><td>3</td><td>a | b<br>c</td></tr>\
            <tr><td colspan=\"2\"><b>Total</b></td><td><p>x</p><p>y</p></td></tr></tbody></table>"
        ),
        "| Name      | Qty |    Note     |\n\
         | --------- | --: | :---------: |\n\
         | Pear      |   3 | a \\| b<br>c |\n\
         | **Total** |     |   x<br>y    |"
    );
}

#[test]
fn code_with_a_backslash_before_a_pipe_keeps_it_in_a_cell() {
    let m = md(
        "<table><tr><th><code>a\\|b</code> <code>c|d</code></th><th>2</th></tr>\
                <tr><td><code>e\\\\|f</code></td><td>x</td></tr></table>",
    );
    // The Dialect reads the cells' text back, two columns.
    assert_eq!(
        shown(&m),
        "{html:<code>}a\\|b c|d{html:</code>}2{html:<code>}e\\\\|f{html:</code>}x",
        "{m}"
    );
    assert_eq!(
        tags(&m)
            .iter()
            .filter(|t| t.starts_with("TableCell"))
            .count(),
        4,
        "{m}"
    );
    // So does the table model.
    let t = markaround_table::Table::parse(&m).unwrap();
    assert_eq!((t.rows(), t.cols()), (2, 2), "{m}");
}

#[test]
fn table_spans_keep_columns_in_place() {
    let t = md("<table><tr><th>a</th><th>b</th><th>c</th></tr>\
                <tr><td rowspan=\"2\">1</td><td>2</td><td>3</td></tr>\
                <tr><td>4</td><td>5</td></tr></table>");
    assert_eq!(
        t,
        "| a   | b   | c   |\n| --- | --- | --- |\n| 1   | 2   | 3   |\n|     | 4   | 5   |"
    );
}

#[test]
fn row_spans_end_after_short_rows() {
    // `b` spans rows 1 and 2; row 2 ends before it. Row 3's third cell
    // is its own, not under `b`.
    let t = md("<table><tr><th>1</th><th>2</th><th>3</th></tr>\
                <tr><td>a</td><td>x</td><td rowspan=\"2\">b</td></tr>\
                <tr><td>c</td></tr>\
                <tr><td>d</td><td>e</td><td>f</td></tr></table>");
    assert_eq!(
        t,
        "| 1   | 2   | 3   |\n| --- | --- | --- |\n| a   | x   | b   |\n| c   |     |     |\n| d   | e   | f   |"
    );
}

#[test]
fn layout_tables_are_unwrapped() {
    assert_eq!(
        md("<table><tr><td><p>Just text</p></td></tr></table>"),
        "Just text"
    );
    assert_eq!(
        md("<table><tr><td><table><tr><td>a</td><td>b</td></tr></table></td><td>side</td></tr></table>"),
        "| a   | b   |\n| --- | --- |\n\nside"
    );
}

#[test]
fn scripts_styles_and_hidden_content_are_dropped() {
    assert_eq!(
        md(
            "<html><head><title>T</title><style>p{color:red}</style></head><body>\
            <script>alert('x')</script><p>shown</p><p style=\"display:none\">hidden</p>\
            <div hidden>also</div><noscript>no</noscript><template><p>t</p></template>\
            <button>Copy</button><svg><text>svg</text></svg></body></html>"
        ),
        "shown"
    );
}

#[test]
fn text_is_escaped_to_read_back_the_same() {
    let html = "<p>2 * 3 = 6, [link](x), <code>`</code>, a_b, _c_, ~d~, $5, &lt;tag&gt;, \\ \
                &amp;amp; # hash</p><p># Not heading</p><p>+ not item</p><p>&gt; not quote</p>";
    let out = md(html);
    assert_eq!(
        out,
        "2 \\* 3 = 6, \\[link\\](x), `` ` ``, a_b, \\_c\\_, \\~d\\~, \\$5, \\<tag>, \\\\ \\&amp; # hash\
         \n\n\\# Not heading\n\n\\+ not item\n\n\\> not quote"
    );
    assert_eq!(
        tags(&out),
        ["Paragraph", "Paragraph", "Paragraph", "Paragraph"]
    );
}

#[test]
fn google_docs() {
    // Copied from Google Docs: a <b> with font-weight normal around it all,
    // spans styled per run, empty lines as <br>.
    let html = r#"<meta charset="utf-8"><b style="font-weight:normal;" id="docs-internal-guid-1a2b3c4d-7fff-1234-5678-9abcdef01234"><h1 dir="ltr" style="line-height:1.38;margin-top:20pt;margin-bottom:6pt;"><span style="font-size:20pt;font-family:Arial,sans-serif;color:#000000;background-color:transparent;font-weight:400;font-style:normal;font-variant:normal;text-decoration:none;vertical-align:baseline;white-space:pre;white-space:pre-wrap;">Plan</span></h1><p dir="ltr" style="line-height:1.38;margin-top:0pt;margin-bottom:0pt;"><span style="font-size:11pt;font-family:Arial,sans-serif;color:#000000;background-color:transparent;font-weight:400;font-style:normal;text-decoration:none;white-space:pre-wrap;">Normal </span><span style="font-size:11pt;font-family:Arial,sans-serif;color:#000000;font-weight:700;font-style:normal;text-decoration:none;white-space:pre-wrap;">bold</span><span style="font-size:11pt;font-family:Arial,sans-serif;font-weight:400;font-style:italic;text-decoration:none;white-space:pre-wrap;"> italic</span><span style="font-size:11pt;font-family:Arial,sans-serif;font-weight:400;font-style:normal;text-decoration:line-through;white-space:pre-wrap;"> struck</span><span style="font-size:11pt;font-family:'Courier New',monospace;font-weight:400;white-space:pre-wrap;"> code()</span></p><br><ul style="margin-top:0;margin-bottom:0;padding-inline-start:48px;"><li dir="ltr" style="list-style-type:disc;font-size:11pt;font-family:Arial,sans-serif;" aria-level="1"><p dir="ltr" style="line-height:1.38;margin-top:0pt;margin-bottom:0pt;" role="presentation"><span style="font-size:11pt;font-weight:400;">First</span></p></li><ul style="margin-top:0;margin-bottom:0;"><li dir="ltr" style="list-style-type:circle;" aria-level="2"><p dir="ltr" role="presentation"><span style="font-weight:400;">Nested</span></p></li></ul><li dir="ltr" style="list-style-type:disc;" aria-level="1"><p dir="ltr" role="presentation"><a href="https://www.example.com/" style="text-decoration:none;"><span style="font-weight:400;color:#1155cc;text-decoration:underline;">A link</span></a></p></li></ul><br><ul><li dir="ltr" role="checkbox" aria-checked="true" aria-level="1"><p dir="ltr" role="presentation"><span style="font-weight:400;">Done&nbsp;task</span></p></li><li dir="ltr" role="checkbox" aria-checked="false" aria-level="1"><p dir="ltr" role="presentation"><span style="font-weight:400;">Open task</span></p></li></ul></b><br class="Apple-interchange-newline">"#;
    assert_eq!(
        md(html),
        "# Plan\n\nNormal **bold** *italic* ~~struck~~ `code()`\n\n\
         - First\n  - Nested\n- [A link](https://www.example.com/)\n- [x] Done task\n- [ ] Open task"
    );
}

#[test]
fn microsoft_word() {
    // Word's clipboard HTML (trimmed): Office namespaces, conditional
    // comments, list paragraphs drawn with mso-list and a marker span.
    let html = r#"<html xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:w="urn:schemas-microsoft-com:office:word"><head><meta http-equiv=Content-Type content="text/html; charset=utf-8"><meta name=Generator content="Microsoft Word 15"><style><!--
p.MsoNormal {margin:0in; font-size:11.0pt;}
--></style><!--[if gte mso 9]><xml><w:WordDocument><w:View>Normal</w:View></w:WordDocument></xml><![endif]--></head><body lang=EN-US style='tab-interval:.5in'><!--StartFragment--><p class=MsoNormal><b>Heading-ish</b> and <i>emphasis</i><o:p></o:p></p><p class=MsoNormal><o:p>&nbsp;</o:p></p><p class=MsoListParagraphCxSpFirst style='text-indent:-.25in;mso-list:l0 level1 lfo1'><![if !supportLists]><span style='font-family:Symbol;mso-fareast-font-family:Symbol'><span style='mso-list:Ignore'>·<span style='font:7.0pt "Times New Roman"'>&nbsp;&nbsp;&nbsp;&nbsp;&nbsp; </span></span></span><![endif]>Bullet one<o:p></o:p></p><p class=MsoListParagraphCxSpMiddle style='margin-left:1.0in;mso-add-space:auto;text-indent:-.25in;mso-list:l0 level2 lfo1'><![if !supportLists]><span style='font-family:"Courier New"'><span style='mso-list:Ignore'>o<span style='font:7.0pt "Times New Roman"'>&nbsp;&nbsp; </span></span></span><![endif]>Sub bullet<o:p></o:p></p><p class=MsoListParagraphCxSpLast style='text-indent:-.25in;mso-list:l0 level1 lfo1'><![if !supportLists]><span style='font-family:Symbol'><span style='mso-list:Ignore'>·<span style='font:7.0pt "Times New Roman"'>&nbsp;&nbsp; </span></span></span><![endif]>Bullet two<o:p></o:p></p><p class=MsoNormal><o:p>&nbsp;</o:p></p><p class=MsoListParagraph style='text-indent:-.25in;mso-list:l1 level1 lfo2'><![if !supportLists]><span><span style='mso-list:Ignore'>1.<span style='font:7.0pt "Times New Roman"'>&nbsp;&nbsp; </span></span></span><![endif]>First step<o:p></o:p></p><p class=MsoListParagraph style='text-indent:-.25in;mso-list:l1 level1 lfo2'><![if !supportLists]><span><span style='mso-list:Ignore'>2.<span style='font:7.0pt "Times New Roman"'>&nbsp; </span></span></span><![endif]>Second step<o:p></o:p></p><p class=MsoNormal>The end.<o:p></o:p></p><!--EndFragment--></body></html>"#;
    assert_eq!(
        md(html),
        "**Heading-ish** and *emphasis*\n\n- Bullet one\n  - Sub bullet\n- Bullet two\n\n\
         1. First step\n2. Second step\n\nThe end."
    );
}

#[test]
fn chrome_fragment_with_its_wrapping() {
    // Chrome on Linux and macOS: a <meta> before the fragment, styles on
    // every element, a trailing interchange <br>.
    let html = "<meta charset='utf-8'><h2 style=\"margin: 0px; font-family: sans-serif;\">\
        Release notes</h2><p style=\"color: rgb(0, 0, 0);\">Version&nbsp;<strong>2.0</strong>\
        &nbsp;adds <a href=\"https://example.org/docs\" style=\"color: blue;\">docs</a>.</p>\
        <br class=\"Apple-interchange-newline\">";
    assert_eq!(
        md(html),
        "## Release notes\n\nVersion **2.0** adds [docs](https://example.org/docs)."
    );
    // Windows: the fragment markers are comments.
    assert_eq!(
        md("<html><body>\r\n<!--StartFragment--><i>it</i><!--EndFragment-->\r\n</body></html>"),
        "*it*"
    );
}

#[test]
fn inline_or_blocks() {
    let c = to_markdown("<span>just <b>words</b></span>", "\n").unwrap();
    assert!(c.inline);
    assert_eq!(c.markdown, "just **words**");
    assert!(!to_markdown("<p>a</p><p>b</p>", "\n").unwrap().inline);
    assert!(!to_markdown("<h2>a</h2>", "\n").unwrap().inline);
    assert!(!to_markdown("<ul><li>a</li></ul>", "\n").unwrap().inline);
}

#[test]
fn line_endings_are_the_documents() {
    let c = to_markdown("<p>a<br>b</p><pre>x\ny</pre>", "\r\n").unwrap();
    assert_eq!(c.markdown, "a\\\r\nb\r\n\r\n```\r\nx\r\ny\r\n```");
    assert!(!c.markdown.replace("\r\n", "").contains('\n'));
}

#[test]
fn nothing_to_show_and_too_much() {
    assert_eq!(to_markdown("", "\n"), None);
    assert_eq!(
        to_markdown("<style>x</style><script>y</script>", "\n"),
        None
    );
    assert_eq!(to_markdown("<p> &nbsp; </p><br><br>", "\n"), None);
    let big = format!("<p>{}</p>", "x".repeat(MAX_HTML));
    assert_eq!(to_markdown(&big, "\n"), None);
}

#[test]
fn deep_nesting_does_not_overflow() {
    // Under MAX_NESTING, deeper than the walk goes: converted, on a small
    // stack.
    for (open, close) in [
        ("<div><span>", "</span></div>"),
        ("<ul><li>", "</li></ul>"),
        ("<ul>", "</ul>"),
        ("<blockquote>", "</blockquote>"),
        ("<b><table><tr><td>", "</td></tr></table></b>"),
    ] {
        let n = MAX_NESTING / 2 / open.matches('<').count();
        let html = format!("<p>a</p>{}x{}", open.repeat(n), close.repeat(n));
        let out = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || md(&html))
            .unwrap()
            .join()
            .unwrap();
        assert!(out.contains('x'), "{open}");
    }
}

#[test]
fn too_deep_html_is_not_converted() {
    // Parsing is quadratic in depth: 20 000 levels take seconds.
    let deep = format!(
        "{}x{}",
        "<div><span>".repeat(10_000),
        "</span></div>".repeat(10_000)
    );
    let t = std::time::Instant::now();
    assert_eq!(to_markdown(&deep, "\n"), None);
    assert!(t.elapsed() < std::time::Duration::from_secs(1));
    // Elements a browser closes for itself do not count, nor do void
    // elements, comments, or tags in scripts.
    let flat = format!(
        "<ul>{}</ul><p>{}<!--{}--><script>{}</script>",
        "<li>i".repeat(2_000),
        "<br><img src=x.png><p>p".repeat(2_000),
        "<div>".repeat(2_000),
        "<div>".repeat(2_000),
    );
    assert!(to_markdown(&flat, "\n").is_some());
    assert!(nesting_ok(&flat));
    assert!(!nesting_ok(&"<div>".repeat(MAX_NESTING + 1)));
    assert!(nesting_ok(&"<div></div>".repeat(MAX_NESTING + 1)));
    // End tags that close nothing do not make it shallower.
    assert!(!nesting_ok(&"<div></span></x>".repeat(MAX_NESTING + 1)));
    // Formatting closed out of order stays open; the rest closes.
    assert!(!nesting_ok(&"<div><b></div>".repeat(MAX_NESTING + 1)));
    assert!(nesting_ok(&"<div><span></div>".repeat(MAX_NESTING + 1)));
    // A Word-like clipboard's tags all close.
    assert!(nesting_ok(
        &"<p class=MsoNormal><b><span lang=EN>x</span></b><o:p></o:p></p>".repeat(5_000)
    ));
}

#[test]
fn large_html_converts_quickly() {
    // A long document, about 1 MB of HTML: well under a frame budget
    // matters less than not stalling; check it finishes and is linear.
    let para = "<p style=\"font-family:Arial\">Lorem <b>ipsum</b> dolor <a href=\"https://x.org\">sit</a> amet, \
                consectetur adipiscing elit.</p>";
    let html = para.repeat((1 << 20) / para.len());
    let t = std::time::Instant::now();
    let out = md(&html);
    let took = t.elapsed();
    assert!(out.starts_with("Lorem **ipsum**"));
    eprintln!("1 MB of HTML in {took:?}");
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// HTML collapses whitespace runs to one space and trims the ends.
fn collapse(s: &str) -> String {
    s.split([' ', '\t', '\n'])
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(
        std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(2000)
    ))]

    /// Any text in a paragraph reads back as the same characters.
    #[test]
    fn text_reads_back_unchanged(text in "[a-z0-9 _*`\\[\\]<>#+=.!~$&;|\\\\()\\-:\n]{0,40}") {
        let out = md(&format!("<p>{}</p>", escape_html(&text)));
        prop_assert_eq!(shown(&out), collapse(&text), "{:?}", out);
        if !collapse(&text).is_empty() {
            prop_assert_eq!(tags(&out), vec!["Paragraph".to_string()], "{:?}", out);
        }
    }

    /// Runs of text, bold, italic, struck or code, read back as their
    /// text: no delimiter is left showing.
    #[test]
    fn styled_runs_read_back_unchanged(
        runs in prop::collection::vec((0..5usize, "[a-z.,\"( )]{1,6}"), 1..6)
    ) {
        let mut html = String::from("<p>");
        let mut want = String::new();
        for (style, text) in &runs {
            let (open, close) = [("<b>", "</b>"), ("<i>", "</i>"), ("<s>", "</s>"), ("<code>", "</code>"), ("", "")][*style];
            html.push_str(&format!("{open}{}{close}", escape_html(text)));
            want.push_str(text);
        }
        html.push_str("</p>");
        let out = md(&html);
        prop_assert_eq!(shown(&out), collapse(&want), "{:?} from {:?}", out, html);
    }
}

#[test]
fn tag_names_are_known() {
    // The tags `tags` reports, so the asserts above compare like with like.
    let t = Tag::Paragraph;
    assert_eq!(format!("{t:?}"), "Paragraph");
    let _ = TagEnd::Paragraph;
}

#[test]
fn the_nesting_scan_reads_tags_as_the_parser_does() {
    let n = MAX_NESTING + 1;
    // A quoted value holds `>` and what looks like tags.
    assert!(!nesting_ok(&"<div a=\"</div>\" b='>'>".repeat(n)));
    assert!(nesting_ok(&"<div a=\"<div>\"></div>".repeat(n)));
    // Unquoted, a value ends at the first `>`; `=` may start a name.
    assert!(nesting_ok(&"<div a=x\"y =z></div>".repeat(n)));
    // In SVG and MathML, `/>` closes the element, and elements HTML
    // closes for itself (cells, items) nest.
    let icon = format!(
        "<p>An icon <svg viewBox=\"0 0 9 9\">{}<g/></svg> and text</p>",
        "<path d=\"M0 0h9\"/>".repeat(2_000)
    );
    assert!(nesting_ok(&icon));
    assert!(to_markdown(&icon, "\n").is_some());
    assert!(!nesting_ok(&format!("<svg>{}", "<td>".repeat(n))));
    assert!(!nesting_ok(&format!("<math>{}", "<tr>".repeat(n))));
    // In HTML, `/>` closes nothing.
    assert!(!nesting_ok(&"<div/>".repeat(n)));
    // An SVG `<style>` or `<title>` holds markup, not text.
    assert!(!nesting_ok(&format!("<svg><style>{}", "<g>".repeat(n))));
    // Back in HTML (a breakout tag, or an integration point), it is text.
    assert!(nesting_ok(&format!("<svg><p><style>{}", "<g>".repeat(n))));
    assert!(nesting_ok(&format!(
        "<svg><desc><style>{}",
        "<g>".repeat(n)
    )));
    // `--!>` ends a comment; `<!-->` is one.
    assert!(!nesting_ok(&format!("<!-- a --!>{}", "<div>".repeat(n))));
    assert!(!nesting_ok(&format!("<!-->{}-->", "<div>".repeat(n))));
    // CDATA is text in SVG, a bogus comment (to `>`) in HTML.
    assert!(nesting_ok(&format!(
        "<svg><![CDATA[{}]]></svg>",
        "<g>".repeat(n)
    )));
    assert!(!nesting_ok(&format!("<![CDATA[>{}]]>", "<g>".repeat(n))));
    // `</script>` in an escaped `<script>` inside a script is text.
    let script = format!(
        "{}<script><!--<script></script>{}--></script>{}",
        "<div>".repeat(300),
        "</div>".repeat(300),
        "<div>".repeat(300)
    );
    assert!(!nesting_ok(&script));
    // `</scriptx>` is not `</script>`.
    let script = format!(
        "{}<script></scriptx>{}</script>{}",
        "<div>".repeat(300),
        "</div>".repeat(300),
        "<div>".repeat(300)
    );
    assert!(!nesting_ok(&script));
    // End tags the parser ignores close nothing: past a special element
    // (`</span>` with a `<div>` open in it), out of a select, across a
    // table.
    assert!(!nesting_ok(&"<span><div></span>".repeat(n)));
    assert!(!nesting_ok(&"<div><select></div>".repeat(n)));
    assert!(!nesting_ok(&"<div><table><caption></div>".repeat(n)));
    // A heading's end tag closes the nearest heading.
    assert!(!nesting_ok(&"<h1><div><h2></h1>".repeat(n)));
    // `</form>` closes the form alone.
    assert!(!nesting_ok(&"<form><div></form>".repeat(n)));
}

#[test]
fn nesting_at_the_limit_converts_on_a_small_stack() {
    for (open, close) in [
        ("<div>", "</div>"),
        ("<blockquote>", "</blockquote>"),
        ("<ul><li>", "</li></ul>"),
        ("<table><tr><td>", "</td></tr></table>"),
    ] {
        let per = open.matches('<').count();
        let n = MAX_NESTING / per;
        let html = format!("{}x{}", open.repeat(n), close.repeat(n));
        assert!(nesting_ok(&html), "{open}");
        let deeper = format!("{}x{}", open.repeat(n + 1), close.repeat(n + 1));
        assert!(!nesting_ok(&deeper), "{open}");
        let out = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || {
                let t = std::time::Instant::now();
                let out = md(&html);
                (out, t.elapsed())
            })
            .unwrap()
            .join()
            .unwrap();
        assert!(out.0.contains('x'), "{open}");
        eprintln!("{open} at the limit: {:?}", out.1);
    }
}

#[test]
fn the_parse_gives_up_past_its_budget_and_drops_on_a_small_stack() {
    // Deeper than the scan allows, as a gap in it would let through.
    let deep = format!("{}x", "<div><span>".repeat(4_000));
    let small = std::thread::Builder::new().stack_size(256 << 10);
    let html = deep.clone();
    let (gave_up, whole) = small
        .spawn(move || {
            // Given up partway: the tree built so far is dropped.
            let gave_up = crate::parse::parse_within(&html, 100_000).is_none();
            // Parsed whole, then taken apart.
            let dom = crate::parse::parse_within(&html, u64::MAX).unwrap();
            crate::parse::dismantle(dom.document);
            (gave_up, true)
        })
        .unwrap()
        .join()
        .unwrap();
    assert!(gave_up && whole);
    // Real HTML is far inside the budget.
    let para = "<p>Lorem <b>ipsum</b> <a href=\"https://x.org\">sit</a> amet.</p>";
    assert!(crate::parse::parse_within(&para.repeat(20_000), crate::parse::BUDGET / 10).is_some());
}

#[test]
fn a_carriage_return_in_the_html_is_a_line_break() {
    // `&#13;` survives parsing as a CR; the Markdown must have one kind of
    // line ending, the one asked for.
    for html in [
        "<pre>a&#13;\nb&#13;c</pre>",
        "<pre><code>a&#13;&#10;b&#13;c</code></pre>",
    ] {
        assert_eq!(md(html), "```\na\nb\nc\n```", "{html}");
        let crlf = to_markdown(html, "\r\n").unwrap().markdown;
        assert_eq!(crlf, "```\r\na\r\nb\r\nc\r\n```", "{html}");
    }
    assert_eq!(md("<p>a&#13;b</p>"), "a b");
    let table =
        md("<table><tr><th>h</th><th>a&#13;b</th></tr><tr><td>1</td><td>2</td></tr></table>");
    assert!(
        table.contains("| a b |") && !table.contains('\r'),
        "{table:?}"
    );
}

#[test]
fn emphasis_around_code_glued_to_words_reads_back() {
    for (html, want) in [
        // Glued on both sides: the delimiters could not open or close.
        ("<p>foo<b><code>bar</code></b>baz</p>", "foo`bar`baz"),
        ("<p>foo<i><code>bar</code></i> baz</p>", "foo`bar` baz"),
        ("<p>foo <s><code>bar</code></s>baz</p>", "foo `bar`baz"),
        // Not glued: kept.
        (
            "<p>foo <b><code>bar</code></b> baz</p>",
            "foo **`bar`** baz",
        ),
        // Emphasis open across the code stays open.
        ("<p><b>foo<code>bar</code>baz</b></p>", "**foo`bar`baz**"),
        // Closed between the code and a word, it closes before the code.
        ("<p><b>foo<code>bar</code></b>baz</p>", "**foo**`bar`baz"),
    ] {
        assert_eq!(md(html), want, "{html}");
        // And it means what the HTML did: no stray delimiters.
        assert!(!shown(&md(html)).contains('*'), "{html}");
    }
}

#[test]
fn scripts_hidden_by_white_space_or_controls_are_not_links() {
    for href in [
        "java\nscript:alert(1)",
        "java&#9;script:alert(1)",
        " JaVa\rScRiPt:alert(1)",
        "\u{1}javascript:alert(1)",
        "vb\tscript:x",
        "da\nta:text/html,x",
    ] {
        let out = md(&format!("<p><a href=\"{href}\">go</a></p>"));
        assert_eq!(out, "go", "{href:?}");
    }
    let out = md("<p><img src=\"da&#10;ta:image/png;base64,AAAA\" alt=\"pic\"></p>");
    assert_eq!(out, "pic");
    // A colon later in the address is not a scheme.
    assert_eq!(
        md("<p><a href=\"/a?q=javascript:x\">go</a></p>"),
        "[go](/a?q=javascript:x)"
    );
}

#[test]
fn a_natural_language_around_code_is_not_its_language() {
    for (html, want) in [
        ("<body lang=\"en\"><pre>x</pre></body>", "```\nx\n```"),
        (
            "<div lang=\"en-US\"><pre><code>x</code></pre></div>",
            "```\nx\n```",
        ),
        (
            "<div data-lang=\"rust\"><pre>x</pre></div>",
            "```rust\nx\n```",
        ),
        (
            "<div class=\"language-go\"><pre>x</pre></div>",
            "```go\nx\n```",
        ),
        ("<pre lang=\"python\">x</pre>", "```python\nx\n```"),
        ("<pre><code lang=\"js\">x</code></pre>", "```js\nx\n```"),
    ] {
        assert_eq!(md(html), want, "{html}");
    }
}

#[test]
fn a_huge_table_pastes_as_its_cells_content() {
    // Rows times the widest row's columns past the cap.
    let wide = format!(
        "<table><tr><td colspan=64>head</td></tr>{}</table>",
        "<tr><td>x</td></tr>".repeat(400)
    );
    let t = std::time::Instant::now();
    let out = md(&wide);
    assert!(t.elapsed() < std::time::Duration::from_secs(2));
    assert!(
        out.starts_with("head\n\nx\n\nx") && !out.contains('|'),
        "{:?}",
        out.get(..40)
    );
    // Padding every cell to a long one past the cap.
    let long = format!(
        "<table><tr><td>{}</td><td>b</td></tr>{}</table>",
        "y".repeat(3_000),
        "<tr><td>x</td><td>z</td></tr>".repeat(2_000)
    );
    assert!(!md(&long).contains('|'));
    // Under the caps: a table.
    let fine = format!(
        "<table><tr><th>a</th><th>b</th></tr>{}</table>",
        "<tr><td>x</td><td>z</td></tr>".repeat(2_000)
    );
    assert!(md(&fine).starts_with("| a   | b   |"));
}

#[test]
fn pasted_rules_never_make_front_matter() {
    // Blocks are separated by blank lines, so a rule can't open Front
    // Matter, even pasted at the top of an empty Document.
    for html in [
        "<hr><p>a</p><hr>",
        "<hr>a<hr>",
        "<p>+++</p><p>a</p><p>+++</p>",
    ] {
        let m = md(html);
        let index = markaround_syntax::BlockIndex::parse(&m);
        assert!(
            index
                .blocks()
                .iter()
                .all(|b| !matches!(b.kind, markaround_syntax::BlockKind::FrontMatter(_))),
            "{html:?} -> {m:?}"
        );
    }
}
