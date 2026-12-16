use super::*;
use markaround_syntax::decorate::decorate;

#[test]
fn info_strings_name_languages_by_first_word_and_alias() {
    for (info, want) in [
        ("rust", Some(Lang::Rust)),
        ("rs", Some(Lang::Rust)),
        ("Rust", Some(Lang::Rust)),
        ("RUST ignore", Some(Lang::Rust)),
        ("rust,ignore", Some(Lang::Rust)),
        ("py", Some(Lang::Python)),
        ("python3", Some(Lang::Python)),
        ("js", Some(Lang::JavaScript)),
        ("jsx", Some(Lang::JavaScript)),
        ("ts", Some(Lang::TypeScript)),
        ("tsx", Some(Lang::Tsx)),
        ("sh", Some(Lang::Bash)),
        ("zsh", Some(Lang::Bash)),
        ("shell", Some(Lang::Bash)),
        ("yml", Some(Lang::Yaml)),
        ("c++", Some(Lang::Cpp)),
        ("C++", Some(Lang::Cpp)),
        ("cs", Some(Lang::CSharp)),
        ("c#", Some(Lang::CSharp)),
        ("golang", Some(Lang::Go)),
        ("kt", Some(Lang::Kotlin)),
        ("rb", Some(Lang::Ruby)),
        ("Dockerfile", Some(Lang::Dockerfile)),
        ("makefile", Some(Lang::Make)),
        ("patch", Some(Lang::Diff)),
        ("mermaid", Some(Lang::Mermaid)),
        ("Mermaid", Some(Lang::Mermaid)),
        ("mmd", Some(Lang::Mermaid)),
        ("{.python}", Some(Lang::Python)),
        ("{python linenos=true}", Some(Lang::Python)),
        ("  json  title=x", Some(Lang::Json)),
        ("", None),
        ("   ", None),
        ("text", None),
        ("brainfuck", None),
        ("rusty", None),
    ] {
        assert_eq!(Lang::from_info(info), want, "{info:?}");
    }
}

/// The highlighted text of `code`, with roles.
fn spans(lang: Lang, code: &str) -> Vec<(String, Role)> {
    highlight(lang, code)
        .into_iter()
        .map(|h| (code[h.range].to_string(), h.role))
        .collect()
}

fn has(s: &[(String, Role)], text: &str, role: Role) -> bool {
    s.iter().any(|(t, r)| t == text && *r == role)
}

#[test]
fn rust_keywords_strings_numbers_and_comments() {
    let s = spans(
        Lang::Rust,
        "fn main() {\n    let x: u32 = 42; // answer\n    println!(\"hi\");\n}\n",
    );
    assert!(has(&s, "fn", Role::Keyword), "{s:?}");
    assert!(has(&s, "let", Role::Keyword), "{s:?}");
    assert!(has(&s, "main", Role::Function), "{s:?}");
    assert!(has(&s, "u32", Role::Type), "{s:?}");
    assert!(has(&s, "42", Role::Constant), "{s:?}");
    assert!(has(&s, "// answer", Role::Comment), "{s:?}");
    assert!(has(&s, "\"hi\"", Role::String), "{s:?}");
}

#[test]
fn python_json_and_diff() {
    let s = spans(Lang::Python, "def f(x):\n    return 'a'  # c\n");
    assert!(has(&s, "def", Role::Keyword), "{s:?}");
    assert!(has(&s, "return", Role::Keyword), "{s:?}");
    assert!(has(&s, "f", Role::Function), "{s:?}");
    assert!(has(&s, "'a'", Role::String), "{s:?}");
    assert!(has(&s, "# c", Role::Comment), "{s:?}");

    let s = spans(Lang::Json, "{\"k\": [1, true, null]}");
    assert!(has(&s, "\"k\"", Role::Property), "{s:?}");
    assert!(has(&s, "1", Role::Constant), "{s:?}");
    assert!(has(&s, "true", Role::Constant), "{s:?}");

    let s = spans(Lang::Diff, "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new\n");
    assert!(
        s.iter()
            .any(|(t, r)| t.starts_with("-old") && *r == Role::Deleted),
        "{s:?}"
    );
    assert!(
        s.iter()
            .any(|(t, r)| t.starts_with("+new") && *r == Role::Inserted),
        "{s:?}"
    );
}

#[test]
fn mermaid_diagrams_and_their_front_matter() {
    let s = spans(
        Lang::Mermaid,
        "---\nconfig:\n  theme: dark\n---\nflowchart TD\n  %% note\n  A[\"Go\"] --> B\n",
    );
    assert!(has(&s, "flowchart", Role::Keyword), "{s:?}");
    assert!(has(&s, "config:", Role::Property), "{s:?}");
    assert!(
        s.iter()
            .any(|(t, r)| t.contains("note") && *r == Role::Comment),
        "{s:?}"
    );
    assert!(has(&s, "-->", Role::Punctuation), "{s:?}");
    let s = spans(
        Lang::Mermaid,
        "sequenceDiagram\n  participant A\n  A->>B: hi\n",
    );
    assert!(has(&s, "sequenceDiagram", Role::Keyword), "{s:?}");
    assert!(has(&s, "participant", Role::Keyword), "{s:?}");
}

#[test]
fn php_snippets_with_and_without_tags() {
    let s = spans(Lang::Php, "echo $x;\n");
    assert!(has(&s, "echo", Role::Keyword), "{s:?}");
    let s = spans(Lang::Php, "<?php\necho $x;\n");
    assert!(has(&s, "echo", Role::Keyword), "{s:?}");
}

#[test]
fn html_highlights_its_scripts() {
    let s = spans(
        Lang::Html,
        "<p class=\"a\">x</p><script>let y = 1;</script>",
    );
    assert!(has(&s, "p", Role::Type), "{s:?}");
    assert!(has(&s, "class", Role::Property), "{s:?}");
    assert!(has(&s, "let", Role::Keyword), "{s:?}");
}

/// Highlights are sorted, disjoint and on char boundaries, multibyte text
/// and CRLF included.
#[test]
fn highlights_are_sorted_disjoint_and_on_char_boundaries() {
    let code = "// héllo wörld\r\nlet s = \"ünï\"; // ✓\r\nfn f() {}\r\n";
    let hl = highlight(Lang::Rust, code);
    assert!(!hl.is_empty());
    for w in hl.windows(2) {
        assert!(w[0].range.end <= w[1].range.start, "{hl:?}");
    }
    for h in &hl {
        assert!(h.range.start < h.range.end);
        assert!(code.is_char_boundary(h.range.start) && code.is_char_boundary(h.range.end));
    }
}

/// The only fenced block of `doc`, its code and its highlights in
/// Document offsets.
fn doc_spans(doc: &str) -> Vec<(String, Role)> {
    let d = decorate(doc, 0);
    let f = &d.fences[0];
    let lang = Lang::from_info(f.lang.as_deref().unwrap_or("")).unwrap();
    let code = f.code_in(doc);
    let hl = highlight(lang, &code);
    to_document(f, &code, &hl)
        .into_iter()
        .map(|(r, role)| {
            assert!(doc.is_char_boundary(r.start) && doc.is_char_boundary(r.end));
            (doc[r].to_string(), role)
        })
        .collect()
}

#[test]
fn document_ranges_skip_quote_markers_and_keep_crlf_out_of_tokens() {
    let doc = "> ```rust\r\n> let x = 1; // é\r\n> fn y() {}\r\n> ```\r\n";
    let s = doc_spans(doc);
    assert!(has(&s, "let", Role::Keyword), "{s:?}");
    assert!(has(&s, "1", Role::Constant), "{s:?}");
    assert!(has(&s, "fn", Role::Keyword), "{s:?}");
    assert!(has(&s, "y", Role::Function), "{s:?}");
    // No range covers a quote marker.
    assert!(s.iter().all(|(t, _)| !t.contains('>')), "{s:?}");
    assert!(
        s.iter()
            .any(|(t, r)| t.trim_end() == "// é" && *r == Role::Comment),
        "{s:?}"
    );
}

#[test]
fn document_ranges_skip_list_indents() {
    let doc = "- item\n\n  ```py\n  x = 'a'\n  if x: pass\n  ```\n";
    let s = doc_spans(doc);
    assert!(has(&s, "'a'", Role::String), "{s:?}");
    assert!(has(&s, "if", Role::Keyword), "{s:?}");
    assert!(s.iter().all(|(t, _)| !t.starts_with(' ')), "{s:?}");
}

#[test]
fn document_ranges_of_a_highlight_split_across_lines() {
    // A block comment over two quoted lines comes back as one range per
    // line, the quote marker between them left out.
    let doc = "> ```c\n> /* a\n> b */ int x;\n> ```\n";
    let s = doc_spans(doc);
    assert!(has(&s, "/* a\n", Role::Comment), "{s:?}");
    assert!(has(&s, "b */", Role::Comment), "{s:?}");
    assert!(has(&s, "int", Role::Type), "{s:?}");
}

#[test]
fn spaces_from_a_tab_map_to_no_document_text() {
    let doc = "abc\n";
    let f = FencedCode {
        range: 0..4,
        open: 0..0,
        close: None,
        lang: None,
        front_matter: false,
        code: vec![CodePiece::Spaces(2), CodePiece::Slice(0..4)],
    };
    let code = "  abc\n";
    let hl = [Highlight {
        range: 0..5,
        role: Role::String,
    }];
    assert_eq!(to_document(&f, code, &hl), vec![(0..3, Role::String)]);
    assert_eq!(&doc[0..3], "abc");
}

/// Code that is not what the pieces add up to maps to nothing.
#[test]
fn stale_code_maps_to_nothing() {
    let doc = "```rust\nlet x = 1;\n```\n";
    let d = decorate(doc, 0);
    let f = &d.fences[0];
    let hl = highlight(Lang::Rust, "let x = 12;\n");
    assert!(to_document(f, "let x = 12;\n", &hl).is_empty());
    let code = f.code_in(doc);
    assert!(!to_document(f, &code, &highlight(Lang::Rust, &code)).is_empty());
}

/// A grammar is built when its first block is highlighted, not before.
#[test]
fn a_grammar_loads_on_first_use() {
    // Lua is highlighted by no other unit test.
    assert!(!is_loaded(Lang::Lua, ""));
    let s = spans(Lang::Lua, "local x = 1 -- c\n");
    assert!(is_loaded(Lang::Lua, ""));
    assert!(has(&s, "local", Role::Keyword), "{s:?}");
}

/// A highlight stops early, and says so, when cancelled or out of time,
/// rather than holding its thread; with time to spare it finishes.
#[test]
fn highlighting_stops_when_cancelled_or_out_of_time() {
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant};
    let code = "let x = 1;\n".repeat(200);
    let flag = AtomicUsize::new(1);
    let cancelled = Limits {
        cancel: Some(&flag),
        deadline: None,
    };
    assert_eq!(
        highlight_within(Lang::Rust, &code, cancelled),
        Err(Stopped::Cancelled)
    );
    let late = Limits {
        cancel: None,
        deadline: Some(Instant::now()),
    };
    assert_eq!(
        highlight_within(Lang::Rust, &code, late),
        Err(Stopped::TimedOut)
    );
    flag.store(0, std::sync::atomic::Ordering::Relaxed);
    let ample = Limits {
        cancel: Some(&flag),
        deadline: Some(Instant::now() + Duration::from_secs(60)),
    };
    let done = highlight_within(Lang::Rust, &code, ample).unwrap();
    assert_eq!(done, highlight(Lang::Rust, &code));
    assert!(!done.is_empty());
}

/// HTML's injections query names only the languages `is_loaded` checks
/// for, so it never misses a grammar a page could build.
#[test]
fn is_loaded_knows_every_language_html_injects() {
    let mut named = vec![];
    for line in tree_sitter_html::INJECTIONS_QUERY.lines() {
        if let Some(rest) = line.split("injection.language \"").nth(1) {
            let name = rest.split('"').next().unwrap();
            named.push(Lang::from_info(name).unwrap());
        }
    }
    let known: Vec<Lang> = HTML_INJECTIONS.iter().map(|t| t.1).collect();
    assert_eq!(named, known);
    let page = "<SCRIPT>let a;</SCRIPT><Style>p {}</Style>";
    assert_eq!(injections(Lang::Html, page).collect::<Vec<_>>(), known);
    assert_eq!(injections(Lang::Html, "<p>a</p>").count(), 0);
    assert_eq!(injections(Lang::Xml, page).count(), 0);
}

/// scripts/budget-memory measures the app with every grammar built, so its
/// Document has one non-empty block per grammar: one in every language, and
/// PHP with and without `<?php`. A language added to `Lang::ALL` must be
/// added there too. The script counts the blocks to know how many grammars
/// the app must log having built.
#[test]
fn the_memory_budget_document_builds_every_grammar() {
    let doc = include_str!("../../../scripts/fixtures/budget-memory.md");
    let d = decorate(doc, 0);
    assert_eq!(d.fences.len(), Grammar::COUNT, "one block per grammar");
    let mut built = [false; Grammar::COUNT];
    for f in &d.fences {
        let lang = Lang::from_info(f.lang.as_deref().unwrap_or("")).unwrap();
        let code = f.code_in(doc);
        assert!(!code.trim().is_empty(), "an empty {lang:?} block");
        built[grammar_for(lang, &code).index()] = true;
    }
    for lang in Lang::ALL {
        assert!(built[Grammar::Lang(lang).index()], "no {lang:?} block");
    }
    assert!(
        built[Grammar::PhpOnly.index()],
        "no PHP block without <?php"
    );
    assert!(built.iter().all(|&b| b), "a grammar no block builds");
}

#[test]
fn front_matter_is_highlighted_in_its_language() {
    let s = doc_spans("---\ntitle: \"x\"\ncount: 3\n---\n# Body\n");
    assert!(has(&s, "\"x\"", Role::String), "{s:?}");
    assert!(has(&s, "3", Role::Constant), "{s:?}");
    // Nothing outside the fences is highlighted.
    assert!(
        s.iter().all(|(t, _)| !t.contains('-') && !t.contains('#')),
        "{s:?}"
    );
    let s = doc_spans("+++\ntitle = \"x\"\n+++\n");
    assert!(has(&s, "\"x\"", Role::String), "{s:?}");
}
