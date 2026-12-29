//! Reference links' definitions (`[label]: destination`): a block is
//! decorated alone, and most are defined in another.

use crate::{dialect_options, Block, BlockKind};
use pulldown_cmark::Parser;
use std::collections::HashMap;
use std::ops::Range;
use unicase::UniCase;

/// Where a Document's reference links lead, by label: matched as the parser
/// matches them, which gives them trimmed, with single spaces.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkDefs(HashMap<UniCase<String>, String>);

/// The definitions in a part of a Document. They depend on its text alone,
/// so they hold while that does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub range: Range<usize>,
    defs: Vec<(String, String)>,
}

impl Part {
    fn read(range: Range<usize>, text: &str) -> Self {
        let parser = Parser::new_ext(text, dialect_options());
        let defs = parser.reference_definitions().iter();
        let defs = defs.map(|(label, def)| (label.to_owned(), def.dest.to_string()));
        Self {
            defs: defs.collect(),
            range,
        }
    }
}

impl LinkDefs {
    /// The definitions of the Document with these top-level `blocks`, read
    /// through `slice` (a byte range, `None` if invalid). `marks` is where
    /// the text says `]:`, in order, as every definition does.
    ///
    /// The parser makes no block of a definition: those at the top level
    /// are between the blocks, the others inside quotes, lists and
    /// footnotes.
    ///
    /// `parts` is what was read of the text before, in order, each where it
    /// is now, and is left as what was read of this one: a long list is not
    /// parsed again for an edit elsewhere.
    pub fn find(
        blocks: &[Block],
        text_len: usize,
        marks: impl IntoIterator<Item = usize>,
        slice: impl Fn(Range<usize>) -> Option<String>,
        parts: &mut Vec<Part>,
    ) -> Self {
        let mut before = std::mem::take(parts).into_iter().peekable();
        let mut all = Self::default();
        // What was read ends here.
        let mut read = 0;
        for at in marks {
            if at < read {
                continue;
            }
            let i = blocks.partition_point(|b| b.range.end <= at);
            let last = i.checked_sub(1).and_then(|i| blocks.get(i));
            let last = last.map_or(0, |b| b.range.end);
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
                    // From the start of its first line: a tab in it goes
                    // as far as the column it is in says.
                    let gap = slice(last..b.range.start).unwrap_or_default();
                    let line = gap.rfind(['\n', '\r']).map_or(0, |i| i + 1);
                    last + line..b.range.end
                }
                next => last..next.map_or(text_len, |b| b.range.start),
            };
            read = around.end;
            while before.next_if(|p| p.range.start < around.start).is_some() {}
            let part = match before.next_if(|p| p.range == around) {
                Some(p) => Some(p),
                None => slice(around.clone()).map(|t| Part::read(around, &t)),
            };
            if let Some(part) = part {
                all.add(&part);
                parts.push(part);
            }
        }
        all
    }

    /// Add the definitions in `part`, which comes after what was added
    /// before: the first of two with the same label counts.
    fn add(&mut self, part: &Part) {
        for (label, dest) in &part.defs {
            self.0
                .entry(UniCase::new(label.clone()))
                .or_insert_with(|| dest.clone());
        }
    }

    /// Where a link to `label` leads, if it is defined.
    pub fn get(&self, label: &str) -> Option<&str> {
        if self.0.is_empty() {
            return None;
        }
        self.0
            .get(&UniCase::new(label.to_owned()))
            .map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decorate::decorate_with;
    use crate::BlockIndex;
    use proptest::prelude::*;

    fn defs(text: &str) -> LinkDefs {
        let marks = text.match_indices("]:").map(|(at, _)| at);
        find(text, marks, &mut vec![])
    }

    fn find(text: &str, marks: impl Iterator<Item = usize>, parts: &mut Vec<Part>) -> LinkDefs {
        let slice = |r: Range<usize>| text.get(r).map(str::to_owned);
        let index = BlockIndex::parse(text);
        LinkDefs::find(index.blocks(), text.len(), marks, slice, parts)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(
            std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(4000)
        ))]
        /// The definitions are those pulldown-cmark finds in the whole text.
        #[test]
        fn agrees_with_the_whole_text(parts in prop::collection::vec(piece(), 0..16)) {
            let text = parts.concat();
            let mut whole = LinkDefs::default();
            whole.add(&Part::read(0..text.len(), &text));
            prop_assert_eq!(defs(&text), whole, "{:?}", text);
        }
    }

    fn piece() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec![
            "\n",
            "\n",
            "\r\n",
            "\n\n",
            " ",
            "  ",
            "   ",
            "\t",
            "    ",
            "> ",
            ">",
            "- ",
            "1. ",
            "[^1]: ",
            "> [!NOTE]\n",
            "# ",
            "```\n",
            "| a |\n|---|\n",
            "<div>\n",
            "<!--",
            "-->",
            "word",
            "[a]: x",
            "[A]: y",
            "[b]:\n",
            "[\u{df}]: z",
            "[SS]: w",
            "[a\u{a0}b]: v",
            "[a  b]: u",
            "[a]",
            "[",
            "]:",
            " 'title'",
            "`",
            "$$\n",
            "\\",
        ])
    }

    /// Neon: labels were matched by lower case and any white space.
    #[test]
    fn labels_match_as_the_parser_matches_them() {
        assert_eq!(drawn("[\u{df}]\n\n[SS]: u\n").0, ["[\u{df}] u"]);
        assert_eq!(drawn("[a\u{a0}b]\n\n[a b]: u\n").0, [""; 0]);
    }

    /// Neon: a quote after spaces was read without them, and its tabs went
    /// another way.
    #[test]
    fn tabs_go_as_far_as_in_the_document() {
        assert_eq!(defs("p\n\n >\t  [a]: x\n").get("a"), Some("x"));
        assert_eq!(defs("p\n\n   >\t [a]: x\n").get("a"), None);
    }

    #[test]
    fn a_part_read_before_is_not_read_again() {
        let text = "[a]: x\n\n- [b]: y\n\np\n\n> [c]: z\n";
        let marks = || text.match_indices("]:").map(|(at, _)| at);
        let mut parts = vec![];
        let all = find(text, marks(), &mut parts);
        assert_eq!(parts.len(), 3);
        // The second is known, though not as the text has it; the third is
        // not; and one is where nothing is now.
        parts[1].defs = vec![("k".into(), "known".into())];
        parts[2].range.start += 1;
        parts.insert(
            1,
            Part {
                range: 1..2,
                defs: vec![("no".into(), String::new())],
            },
        );
        let d = find(text, marks(), &mut parts);
        assert_eq!(
            (d.get("a"), d.get("k"), d.get("c")),
            (Some("x"), Some("known"), Some("z"))
        );
        assert_eq!((d.get("b"), d.get("no"), parts.len()), (None, None, 3));
        assert_eq!(find(text, marks(), &mut vec![]), all);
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

    /// Neon: with its definition in the same block, the `[]` was left out.
    #[test]
    fn a_collapsed_link_holds_its_brackets() {
        let (links, images) = drawn("> [g][] ![g][]\n>\n> [g]: u\n");
        assert_eq!(
            (links, images),
            (vec!["[g][] u".into()], vec!["g u".into()])
        );
        let (links, _) = drawn("> [![p][]][g]\n>\n> [p]: a.png\n> [g]: u\n");
        assert_eq!(links, ["[![p][]][g] u"]);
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
