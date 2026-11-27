//! MarkAround app shell (v0.1 skeleton): opens a Document and shows its text.
//! The canvas, Ribbon, tabs and save flow build on this.

use gpui_kit::*;
use markaround_syntax::BlockIndex;
use markaround_text::Buffer;

struct DocumentView {
    name: String,
    text: String,
    blocks: usize,
    note: Option<&'static str>,
}

impl DocumentView {
    fn open(path: Option<String>) -> Self {
        let Some(path) = path else {
            return Self {
                name: "Untitled".into(),
                text: String::new(),
                blocks: 0,
                note: None,
            };
        };
        match std::fs::read(&path) {
            Ok(bytes) => match Buffer::open(&bytes) {
                Ok(buf) => {
                    let text = buf.text();
                    let blocks = BlockIndex::parse(&text).blocks().len();
                    Self {
                        name: path,
                        text,
                        blocks,
                        note: None,
                    }
                }
                Err(_) => Self {
                    name: path,
                    text: String::from_utf8_lossy(&bytes).into_owned(),
                    blocks: 0,
                    note: Some("Not UTF-8: opened read-only."),
                },
            },
            Err(e) => Self {
                name: path,
                text: format!("Cannot open file: {e}"),
                blocks: 0,
                note: None,
            },
        }
    }
}

impl Render for DocumentView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .p_4()
            .gap_2()
            .child(format!("{} — {} blocks", self.name, self.blocks))
            .children(self.note)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .children(self.text.lines().map(|l| div().child(l.to_string()))),
            )
    }
}

fn main() {
    let path = std::env::args().nth(1);
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
            cx.new(|_| DocumentView::open(path))
        })
        .expect("failed to open window");
    });
}
