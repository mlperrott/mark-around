//! Reference links' definitions (`[label]: destination`): a block is
//! decorated alone, and most are defined in another.

use crate::{dialect_options, Block, BlockKind};
use pulldown_cmark::Parser;
use std::collections::HashMap;
use std::ops::Range;

/// Where a Document's reference links lead, by label.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkDefs(HashMap<String, String>);

impl LinkDefs {
    /// The definitions of the Document with these top-level `blocks`, read
    /// through `slice` (a byte range, `None` if invalid). `marks` is where
    /// the text says `]:`, in order, as every definition does.
    ///
    /// The parser makes no block of a definition: those at the top level
    /// are between the blocks, the others inside quotes, lists and
    /// footnotes.
    pub fn find(
        blocks: &[Block],
        text_len: usize,
        marks: impl IntoIterator<Item = usize>,
        slice: impl Fn(Range<usize>) -> Option<String>,
    ) -> Self {
        let mut all = Self::default();
        // What was read ends here.
        let mut read = 0;
        for at in marks {
            if at < read {
                continue;
            }
            let i = blocks.partition_point(|b| b.range.end <= at);
            let around = match blocks.get(i) {
                Some(b) if b.range.start <= at => {
                    let holds = matches!(
                        b.kind,
                        BlockKind::BlockQuote
                            | BlockKind::Alert
                            | BlockKind::List
                            | BlockKind::Footnote
                    );
                    read = b.range.end;
                    if !holds {
                        continue;
                    }
                    b.range.clone()
                }
                next => {
                    let from = i.checked_sub(1).and_then(|i| blocks.get(i));
                    from.map_or(0, |b| b.range.end)..next.map_or(text_len, |b| b.range.start)
                }
            };
            read = around.end;
            if let Some(t) = slice(around) {
                all.add(&t);
            }
        }
        all
    }

    /// Add the definitions in `text`, which comes after what was added
    /// before: the first of two with the same label counts.
    fn add(&mut self, text: &str) {
        let parser = Parser::new_ext(text, dialect_options());
        for (label, def) in parser.reference_definitions().iter() {
            self.0
                .entry(key(label))
                .or_insert_with(|| def.dest.to_string());
        }
    }

    /// Where a link to `label` leads, if it is defined.
    pub fn get(&self, label: &str) -> Option<&str> {
        if self.0.is_empty() {
            return None;
        }
        self.0.get(&key(label)).map(String::as_str)
    }
}

/// How a label is matched: without regard to case, or to how much white
/// space is where there is some.
fn key(label: &str) -> String {
    let words: Vec<&str> = label.split_whitespace().collect();
    words.join(" ").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decorate::decorate_with;
    use crate::BlockIndex;

    fn defs(text: &str) -> LinkDefs {
        let marks = text.match_indices("]:").map(|(at, _)| at);
        LinkDefs::find(BlockIndex::parse(text).blocks(), text.len(), marks, |r| {
            text.get(r).map(str::to_owned)
        })
    }

    /// The links and images of `text`, each block decorated alone.
    fn drawn(text: &str) -> (Vec<String>, Vec<String>) {
        let defs = defs(text);
        let (mut links, mut images) = (vec![], vec![]);
        for b in BlockIndex::parse(text).blocks() {
            let t = text.get(b.range.clone()).unwrap();
            let d = decorate_with(t, b.range.start, &[], &defs);
            for l in d.links {
                let source = text.get(l.range).unwrap();
                links.push(format!("{source} {}", l.dest));
            }
            images.extend(
                d.images
                    .into_iter()
                    .map(|i| format!("{} {}", i.alt, i.dest)),
            );
        }
        (links, images)
    }

    #[test]
    fn definitions_are_found_wherever_they_may_be() {
        for text in [
            "[a]: x",
            "p\n\n[a]: x\n\np\n",
            "[a]: x\np\n",
            "# h\n[a]: x\n",
            "p\r\n\r\n[a]: x\r\n",
            "> [a]: x\n",
            "- item\n\n  [a]: x\n",
            "[^1]: note\n\n    [a]: x\n",
            "---\nt: 1\n---\n[a]: x\n",
            "[a]:\n  x\n  'title'\n",
        ] {
            assert_eq!(defs(text).get("A"), Some("x"), "{text:?}");
        }
        for text in [
            "```\n[a]: x\n```\n",
            "    [a]: x\n",
            "p\n[a]: x\n",
            "[^a]: x\n",
            "",
        ] {
            assert_eq!(defs(text), LinkDefs::default(), "{text:?}");
        }
    }

    #[test]
    fn the_first_definition_counts_and_labels_match_loosely() {
        let d = defs("[One  Two]: 1\n\np\n\n> [one two]: 2\n\n[ONE\ntwo]: 3\n");
        assert_eq!(d.get("one two"), Some("1"));
        assert_eq!(d.get("one"), None);
        // Also over one in the link's own block.
        let (links, _) = drawn("[a]: first\n\n> [a]\n>\n> [a]: second\n");
        assert_eq!(links, ["[a] first"]);
    }

    #[test]
    fn links_and_images_defined_in_another_block_are_drawn() {
        let (links, images) = drawn(
            "[t *x*][g] [G][] [g] [no] [t][no] \\[g] `[g]` ![p][g] ![g]\n\n\
             ![g][]\n\n- [x] [g]\n\n| [g] |\n|---|\n| [t][g] |\n\n[g]: u\n",
        );
        assert_eq!(
            links,
            [
                "[t *x*][g] u",
                "[G][] u",
                "[g] u",
                "[g] u",
                "[g] u",
                "[t][g] u"
            ]
        );
        assert_eq!(images, ["p u", "g u", "g u"]);
    }

    /// A definition is only a definition: a block without references is
    /// drawn as before.
    #[test]
    fn a_footnote_is_not_a_link() {
        let text = "a[^1]\n\n[^1]: x\n\n[1]: y\n";
        let d = decorate_with("a[^1]", 0, &["1"], &defs(text));
        assert_eq!((d.links.len(), d.notes.len()), (0, 1));
    }
}
