//! Whether HTML is one image and nothing else: a browser's Copy Image puts
//! an `<img>` tag on the clipboard beside the image, whose `src` may be
//! inline `data:` that `to_markdown` drops, keeping only its alt text. So
//! this reads the HTML's tree itself, with the conversion's rules for
//! what is not shown.

use crate::convert::{attr, css, tag, SKIPPED};
use crate::inline::is_ws;
use markup5ever_rcdom::NodeData;

/// What HTML shows, as a paste of the image beside it asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shows {
    /// No text and no image: empty, whitespace, or hidden.
    Nothing,
    /// One `<img>`, whatever its `src` (inline `data:` too), linked or
    /// not, and no text.
    OneImage,
    /// Text, a rule, a checkbox, or more than one image.
    More,
}

/// What `html` shows. None, unread, when it is longer than `MAX_HTML` or
/// nests deeper than `MAX_NESTING`, as `to_markdown` refuses it.
pub fn shows(html: &str) -> Option<Shows> {
    if html.len() > crate::MAX_HTML || !crate::nesting::nesting_ok(html) {
        return None;
    }
    let dom = crate::parse::parse(html)?;
    let mut images = 0;
    let mut more = false;
    // Without recursion: the tree may be deep.
    let mut todo = vec![dom.document.clone()];
    while let Some(node) = todo.pop() {
        let descend = match &node.data {
            NodeData::Document => true,
            NodeData::Text { contents } => {
                more = contents.borrow().chars().any(|c| !is_ws(c));
                false
            }
            NodeData::Element { .. } => {
                let t = tag(&node).unwrap_or_default();
                let c = css(&node);
                if c.hidden || c.mso_ignore || attr(&node, "hidden").is_some() {
                    false
                } else if t == "img" {
                    images += 1;
                    more = images > 1;
                    false
                } else if t == "input" {
                    more = attr(&node, "type").is_some_and(|v| v.eq_ignore_ascii_case("checkbox"));
                    false
                } else if t == "hr" {
                    more = true;
                    false
                } else {
                    !SKIPPED.contains(&t)
                }
            }
            _ => false,
        };
        if more {
            break;
        }
        if descend {
            todo.extend(node.children.borrow().iter().rev().cloned());
        }
    }
    drop(todo);
    crate::parse::dismantle(dom.document);
    Some(match (more, images) {
        (true, _) => Shows::More,
        (false, 0) => Shows::Nothing,
        (false, _) => Shows::OneImage,
    })
}

#[cfg(test)]
mod tests {
    use super::{shows, Shows};

    #[test]
    fn one_image_whatever_its_src() {
        for html in [
            r#"<img src="data:image/png;base64,AAAA" alt="Diagram">"#,
            r#"<meta charset='utf-8'><img src="https://x.org/a.png" alt="A"/>"#,
            r#"<html><body><!--StartFragment--><img src="a.png"><!--EndFragment--></body></html>"#,
            r#"<a href="https://x.org"><img src="data:image/gif;base64,R0"></a>"#,
            r#"<picture><source srcset="a.webp"><img src="a.png"></picture>"#,
            "\u{a0}<img src=a.png>\n",
            r#"<p style="display:none">hidden</p><script>x()</script><img src=a.png>"#,
            r#"<img src=a.png><noscript><img src=b.png></noscript>"#,
            "<img>",
        ] {
            assert_eq!(shows(html), Some(Shows::OneImage), "{html}");
        }
    }

    #[test]
    fn nothing_and_more() {
        for html in ["", "  \n", "<span></span>", "<div hidden>x</div>", "<br>"] {
            assert_eq!(shows(html), Some(Shows::Nothing), "{html:?}");
        }
        for html in [
            "<img src=a.png><img src=b.png>",
            "<img src=a.png alt=A> caption",
            "<p>hi</p>",
            "<img src=a.png><hr>",
            "<input type=checkbox><img src=a.png>",
            "<a href=x>link</a><img src=a.png>",
        ] {
            assert_eq!(shows(html), Some(Shows::More), "{html}");
        }
    }

    #[test]
    fn too_large_or_deep_is_unread() {
        assert_eq!(shows(&"a".repeat(crate::MAX_HTML + 1)), None);
        let deep = format!("{}<img src=a.png>", "<div>".repeat(crate::MAX_NESTING + 1));
        assert_eq!(shows(&deep), None);
    }
}
