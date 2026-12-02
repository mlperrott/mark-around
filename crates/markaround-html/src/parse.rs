//! Parsing with a bound on the parser's work, and taking the tree apart
//! without recursion.
//!
//! The parser's time grows with the square of the nesting depth: each tag
//! may look through every open element. `nesting.rs` refuses deep HTML
//! before parsing, but cannot follow every rule the parser has for
//! misnested tags. So the parser's looks at its elements are also
//! counted, as it asks the tree for their names, and the parse is given up
//! past `BUDGET` of them: a gap in the scan costs a bounded time.

use html5ever::interface::{
    Attribute, ElementFlags, ExpandedName, NextParserState, NodeOrText, QualName, QuirksMode,
    TreeSink,
};
use html5ever::tendril::{StrTendril, TendrilSink};
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use std::borrow::Cow;
use std::cell::Cell;
use std::rc::Rc;

/// The most looks at an element allowed in a parse. A megabyte of real
/// clipboard HTML takes under a million; this many take about 50 ms in a
/// release build (10 000 levels of nesting take 50 million).
pub(crate) const BUDGET: u64 = 20_000_000;

/// How much HTML is given to the parser between checks of its work.
const CHUNK: usize = 4096;

/// `html`, parsed; None if the parse passed `BUDGET`.
pub(crate) fn parse(html: &str) -> Option<RcDom> {
    parse_within(html, BUDGET)
}

pub(crate) fn parse_within(html: &str, budget: u64) -> Option<RcDom> {
    let work = Rc::new(Cell::new(0));
    let dom = RcDom::default();
    let document = dom.document.clone();
    let mut parser = html5ever::parse_document(
        Counted {
            dom,
            work: work.clone(),
        },
        Default::default(),
    );
    let mut start = 0;
    while start < html.len() {
        let mut end = (start + CHUNK).min(html.len());
        while !html.is_char_boundary(end) {
            end += 1;
        }
        parser.process(StrTendril::from_slice(
            html.get(start..end).unwrap_or_default(),
        ));
        start = end;
        if work.get() > budget {
            // The parser holds open elements; once it is gone, the tree
            // is held from its document alone.
            drop(parser);
            dismantle(document);
            return None;
        }
    }
    drop(document);
    Some(parser.finish())
}

/// Take the tree under `node` apart from the top down: dropping a deep
/// tree whole would recurse once per level, and overflow the stack.
pub(crate) fn dismantle(node: Handle) {
    let mut todo = vec![node];
    while let Some(node) = todo.pop() {
        todo.append(&mut node.children.take());
        if let NodeData::Element {
            template_contents, ..
        } = &node.data
        {
            todo.extend(template_contents.take());
        }
    }
}

/// An `RcDom` that counts the parser's looks at its elements.
struct Counted {
    dom: RcDom,
    work: Rc<Cell<u64>>,
}

impl Counted {
    fn tick(&self) {
        self.work.set(self.work.get() + 1);
    }
}

impl TreeSink for Counted {
    type Handle = Handle;
    type Output = RcDom;

    fn finish(self) -> RcDom {
        self.dom
    }

    // RcDom keeps every error; a tag soup has one per tag.
    fn parse_error(&mut self, _msg: Cow<'static, str>) {}

    fn get_document(&mut self) -> Handle {
        self.dom.get_document()
    }

    fn elem_name<'a>(&'a self, target: &'a Handle) -> ExpandedName<'a> {
        self.tick();
        self.dom.elem_name(target)
    }

    fn create_element(
        &mut self,
        name: QualName,
        attrs: Vec<Attribute>,
        flags: ElementFlags,
    ) -> Handle {
        self.dom.create_element(name, attrs, flags)
    }

    fn create_comment(&mut self, text: StrTendril) -> Handle {
        self.dom.create_comment(text)
    }

    fn create_pi(&mut self, target: StrTendril, data: StrTendril) -> Handle {
        self.dom.create_pi(target, data)
    }

    fn append(&mut self, parent: &Handle, child: NodeOrText<Handle>) {
        self.dom.append(parent, child);
    }

    fn append_based_on_parent_node(
        &mut self,
        element: &Handle,
        prev_element: &Handle,
        child: NodeOrText<Handle>,
    ) {
        self.dom
            .append_based_on_parent_node(element, prev_element, child);
    }

    fn append_doctype_to_document(
        &mut self,
        name: StrTendril,
        public_id: StrTendril,
        system_id: StrTendril,
    ) {
        self.dom
            .append_doctype_to_document(name, public_id, system_id);
    }

    fn mark_script_already_started(&mut self, node: &Handle) {
        self.dom.mark_script_already_started(node);
    }

    fn pop(&mut self, node: &Handle) {
        self.dom.pop(node);
    }

    fn get_template_contents(&mut self, target: &Handle) -> Handle {
        self.dom.get_template_contents(target)
    }

    fn same_node(&self, x: &Handle, y: &Handle) -> bool {
        self.tick();
        self.dom.same_node(x, y)
    }

    fn set_quirks_mode(&mut self, mode: QuirksMode) {
        self.dom.set_quirks_mode(mode);
    }

    fn append_before_sibling(&mut self, sibling: &Handle, new_node: NodeOrText<Handle>) {
        self.dom.append_before_sibling(sibling, new_node);
    }

    fn add_attrs_if_missing(&mut self, target: &Handle, attrs: Vec<Attribute>) {
        self.dom.add_attrs_if_missing(target, attrs);
    }

    fn associate_with_form(
        &mut self,
        target: &Handle,
        form: &Handle,
        nodes: (&Handle, Option<&Handle>),
    ) {
        self.dom.associate_with_form(target, form, nodes);
    }

    fn remove_from_parent(&mut self, target: &Handle) {
        self.dom.remove_from_parent(target);
    }

    fn reparent_children(&mut self, node: &Handle, new_parent: &Handle) {
        self.dom.reparent_children(node, new_parent);
    }

    fn is_mathml_annotation_xml_integration_point(&self, handle: &Handle) -> bool {
        self.dom.is_mathml_annotation_xml_integration_point(handle)
    }

    fn set_current_line(&mut self, line_number: u64) {
        self.dom.set_current_line(line_number);
    }

    fn complete_script(&mut self, node: &Handle) -> NextParserState {
        self.dom.complete_script(node)
    }
}
