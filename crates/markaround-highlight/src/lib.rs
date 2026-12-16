//! Syntax highlighting of fenced code blocks' code with tree-sitter
//! (ADR-0003). Document structure comes from pulldown-cmark; this crate
//! only colours the code text between a fenced block's fences, as byte
//! ranges and [`Role`]s. The app maps roles to its Palette's colours.
//!
//! The grammars are compiled into the binary. Each language's parser and
//! highlight configuration is built only the first time a block in that
//! language is highlighted, and then kept for the life of the process.

mod alloc;

use markaround_syntax::decorate::{CodePiece, FencedCode};
use std::cell::RefCell;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::Instant;
use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

/// What a piece of code is, for its colour. Ordinary identifiers and
/// whitespace have no role and are drawn in the text colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    Keyword,
    String,
    Comment,
    /// Numbers, booleans, constants, escapes and symbols.
    Constant,
    /// Function, method and macro names.
    Function,
    /// Types, modules and markup tags.
    Type,
    /// Operators and punctuation.
    Punctuation,
    /// Properties, fields, attributes and keys.
    Property,
    /// A diff's added lines.
    Inserted,
    /// A diff's removed lines.
    Deleted,
}

impl Role {
    pub const ALL: [Role; 10] = [
        Role::Keyword,
        Role::String,
        Role::Comment,
        Role::Constant,
        Role::Function,
        Role::Type,
        Role::Punctuation,
        Role::Property,
        Role::Inserted,
        Role::Deleted,
    ];
}

/// The grammars' capture names this crate recognizes, and their roles.
/// tree-sitter picks the entry that matches the most dot-separated parts
/// of a capture (`keyword.function` matches `keyword`); a capture matching
/// none (`variable`, `embedded`) has no role. An entry mapped to None
/// keeps a longer capture from taking a shorter entry's role.
const NAMES: &[(&str, Option<Role>)] = &[
    ("keyword", Some(Role::Keyword)),
    ("conditional", Some(Role::Keyword)),
    ("repeat", Some(Role::Keyword)),
    ("include", Some(Role::Keyword)),
    ("exception", Some(Role::Keyword)),
    ("storageclass", Some(Role::Keyword)),
    ("preproc", Some(Role::Keyword)),
    ("import", Some(Role::Keyword)),
    ("media", Some(Role::Keyword)),
    ("supports", Some(Role::Keyword)),
    ("keyframes", Some(Role::Keyword)),
    ("charset", Some(Role::Keyword)),
    ("type.qualifier", Some(Role::Keyword)),
    ("variable.builtin", Some(Role::Keyword)),
    ("string", Some(Role::String)),
    ("character", Some(Role::String)),
    ("string.special.key", Some(Role::Property)),
    ("string.special.symbol", Some(Role::Constant)),
    ("escape", Some(Role::Constant)),
    ("comment", Some(Role::Comment)),
    ("number", Some(Role::Constant)),
    ("float", Some(Role::Constant)),
    ("boolean", Some(Role::Constant)),
    ("constant", Some(Role::Constant)),
    ("function", Some(Role::Function)),
    ("method", Some(Role::Function)),
    ("constructor", Some(Role::Function)),
    ("type", Some(Role::Type)),
    ("tag", Some(Role::Type)),
    ("module", Some(Role::Type)),
    ("namespace", Some(Role::Type)),
    ("operator", Some(Role::Punctuation)),
    ("punctuation", Some(Role::Punctuation)),
    ("delimiter", Some(Role::Punctuation)),
    ("property", Some(Role::Property)),
    ("field", Some(Role::Property)),
    ("attribute", Some(Role::Property)),
    ("label", Some(Role::Property)),
    ("variable.member", Some(Role::Property)),
    ("diff.plus", Some(Role::Inserted)),
    ("diff.minus", Some(Role::Deleted)),
    ("error", None),
    ("tag.error", None),
];

/// A language with a compiled-in grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    Bash,
    C,
    Cpp,
    CSharp,
    Css,
    Diff,
    Dockerfile,
    Go,
    Html,
    Java,
    JavaScript,
    Json,
    Kotlin,
    Lua,
    Make,
    Mermaid,
    Php,
    Python,
    Ruby,
    Rust,
    Sql,
    Swift,
    Toml,
    Tsx,
    TypeScript,
    Xml,
    Yaml,
}

impl Lang {
    pub const ALL: [Lang; 27] = [
        Lang::Bash,
        Lang::C,
        Lang::Cpp,
        Lang::CSharp,
        Lang::Css,
        Lang::Diff,
        Lang::Dockerfile,
        Lang::Go,
        Lang::Html,
        Lang::Java,
        Lang::JavaScript,
        Lang::Json,
        Lang::Kotlin,
        Lang::Lua,
        Lang::Make,
        Lang::Mermaid,
        Lang::Php,
        Lang::Python,
        Lang::Ruby,
        Lang::Rust,
        Lang::Sql,
        Lang::Swift,
        Lang::Toml,
        Lang::Tsx,
        Lang::TypeScript,
        Lang::Xml,
        Lang::Yaml,
    ];

    /// The language a fenced block's info string names: its first word,
    /// in any case, by name or a common alias (`rs`, `py`, `sh`, `yml`,
    /// `c++`, ...). A leading `{` or `.` (`{.python}`) is ignored. None
    /// for an unknown language or no info string.
    pub fn from_info(info: &str) -> Option<Lang> {
        let word = info.split_whitespace().next()?;
        let word = word.trim_start_matches(['{', '.']).trim_end_matches('}');
        let word = word.split([',', '{']).next().unwrap_or(word);
        Self::from_name(&word.to_ascii_lowercase())
    }

    fn from_name(name: &str) -> Option<Lang> {
        Some(match name {
            "bash" | "sh" | "shell" | "zsh" | "ksh" | "console" | "shellsession" => Lang::Bash,
            "c" | "h" => Lang::C,
            "cpp" | "c++" | "cc" | "cxx" | "hpp" | "hh" | "hxx" => Lang::Cpp,
            "csharp" | "c#" | "cs" => Lang::CSharp,
            "css" => Lang::Css,
            "diff" | "patch" | "udiff" => Lang::Diff,
            "dockerfile" | "docker" | "containerfile" => Lang::Dockerfile,
            "go" | "golang" => Lang::Go,
            "html" | "htm" | "xhtml" => Lang::Html,
            "java" => Lang::Java,
            "javascript" | "js" | "jsx" | "mjs" | "cjs" | "node" => Lang::JavaScript,
            "json" | "jsonc" | "json5" | "geojson" => Lang::Json,
            "kotlin" | "kt" | "kts" => Lang::Kotlin,
            "lua" => Lang::Lua,
            "make" | "makefile" | "mk" | "mak" => Lang::Make,
            "mermaid" | "mmd" => Lang::Mermaid,
            "php" => Lang::Php,
            "python" | "py" | "python3" | "py3" | "pyi" | "gyp" => Lang::Python,
            "ruby" | "rb" | "gemspec" | "rake" => Lang::Ruby,
            "rust" | "rs" => Lang::Rust,
            "sql" | "postgres" | "postgresql" | "psql" | "mysql" | "sqlite" | "plsql" => Lang::Sql,
            "swift" => Lang::Swift,
            "toml" => Lang::Toml,
            "tsx" => Lang::Tsx,
            "typescript" | "ts" | "mts" | "cts" => Lang::TypeScript,
            "xml" | "svg" | "xsd" | "xsl" | "xslt" | "plist" | "rss" | "atom" => Lang::Xml,
            "yaml" | "yml" => Lang::Yaml,
            _ => return None,
        })
    }
}

/// One highlighted range of the code: bytes `range` of the code string
/// have role `role`. A block's highlights are sorted and don't overlap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Highlight {
    pub range: Range<usize>,
    pub role: Role,
}

/// A grammar, with its queries. PHP has two: with `<?php` tags (text
/// around them is HTML) and without (a bare snippet).
#[derive(Clone, Copy)]
enum Grammar {
    Lang(Lang),
    PhpOnly,
}

impl Grammar {
    const COUNT: usize = Lang::ALL.len() + 1;

    fn index(self) -> usize {
        match self {
            Grammar::Lang(l) => l as usize,
            Grammar::PhpOnly => Lang::ALL.len(),
        }
    }

    /// The parser, highlights query and injections query.
    fn parts(self) -> (tree_sitter::Language, String, &'static str) {
        use tree_sitter_javascript as js;
        use tree_sitter_typescript as ts;
        let (lang, hl, inj): (tree_sitter_language::LanguageFn, String, &str) = match self {
            Grammar::Lang(l) => match l {
                Lang::Bash => (
                    tree_sitter_bash::LANGUAGE,
                    tree_sitter_bash::HIGHLIGHT_QUERY.into(),
                    "",
                ),
                Lang::C => (
                    tree_sitter_c::LANGUAGE,
                    tree_sitter_c::HIGHLIGHT_QUERY.into(),
                    "",
                ),
                // C++'s query adds to C's. Of the patterns that match a
                // node, the last wins: the more specific query goes last.
                Lang::Cpp => (
                    tree_sitter_cpp::LANGUAGE,
                    [
                        tree_sitter_c::HIGHLIGHT_QUERY,
                        tree_sitter_cpp::HIGHLIGHT_QUERY,
                    ]
                    .concat(),
                    "",
                ),
                Lang::CSharp => (
                    tree_sitter_c_sharp::LANGUAGE,
                    tree_sitter_c_sharp::HIGHLIGHTS_QUERY.into(),
                    "",
                ),
                Lang::Css => (
                    tree_sitter_css::LANGUAGE,
                    tree_sitter_css::HIGHLIGHTS_QUERY.into(),
                    "",
                ),
                Lang::Diff => (tree_sitter_diff::LANGUAGE, DIFF_QUERY.into(), ""),
                Lang::Dockerfile => (
                    tree_sitter_containerfile::LANGUAGE,
                    tree_sitter_containerfile::HIGHLIGHTS_QUERY.into(),
                    "",
                ),
                Lang::Go => (
                    tree_sitter_go::LANGUAGE,
                    tree_sitter_go::HIGHLIGHTS_QUERY.into(),
                    "",
                ),
                // A page's scripts and styles are highlighted too.
                Lang::Html => (
                    tree_sitter_html::LANGUAGE,
                    tree_sitter_html::HIGHLIGHTS_QUERY.into(),
                    tree_sitter_html::INJECTIONS_QUERY,
                ),
                Lang::Java => (
                    tree_sitter_java::LANGUAGE,
                    tree_sitter_java::HIGHLIGHTS_QUERY.into(),
                    "",
                ),
                Lang::JavaScript => (
                    js::LANGUAGE,
                    [js::HIGHLIGHT_QUERY, js::JSX_HIGHLIGHT_QUERY].concat(),
                    "",
                ),
                // Its query was written for the first matching pattern to
                // win: say again that keys are keys, last.
                Lang::Json => (
                    tree_sitter_json::LANGUAGE,
                    [tree_sitter_json::HIGHLIGHTS_QUERY, JSON_KEYS].concat(),
                    "",
                ),
                Lang::Kotlin => (tree_sitter_kotlin_ng::LANGUAGE, KOTLIN_QUERY.into(), ""),
                Lang::Lua => (
                    tree_sitter_lua::LANGUAGE,
                    tree_sitter_lua::HIGHLIGHTS_QUERY.into(),
                    "",
                ),
                Lang::Make => (
                    tree_sitter_make::LANGUAGE,
                    tree_sitter_make::HIGHLIGHTS_QUERY.into(),
                    "",
                ),
                Lang::Mermaid => (
                    tree_sitter_mermaid::LANGUAGE,
                    tree_sitter_mermaid::HIGHLIGHTS_QUERY.into(),
                    "",
                ),
                Lang::Php => (
                    tree_sitter_php::LANGUAGE_PHP,
                    tree_sitter_php::HIGHLIGHTS_QUERY.into(),
                    "",
                ),
                Lang::Python => (
                    tree_sitter_python::LANGUAGE,
                    tree_sitter_python::HIGHLIGHTS_QUERY.into(),
                    "",
                ),
                Lang::Ruby => (
                    tree_sitter_ruby::LANGUAGE,
                    tree_sitter_ruby::HIGHLIGHTS_QUERY.into(),
                    "",
                ),
                Lang::Rust => (
                    tree_sitter_rust::LANGUAGE,
                    tree_sitter_rust::HIGHLIGHTS_QUERY.into(),
                    "",
                ),
                Lang::Sql => (
                    tree_sitter_sequel::LANGUAGE,
                    tree_sitter_sequel::HIGHLIGHTS_QUERY.into(),
                    "",
                ),
                Lang::Swift => (
                    tree_sitter_swift::LANGUAGE,
                    tree_sitter_swift::HIGHLIGHTS_QUERY.into(),
                    "",
                ),
                Lang::Toml => (
                    tree_sitter_toml_ng::LANGUAGE,
                    tree_sitter_toml_ng::HIGHLIGHTS_QUERY.into(),
                    "",
                ),
                // TypeScript's query adds to JavaScript's, and TSX's to
                // both and JSX's.
                Lang::Tsx => (
                    ts::LANGUAGE_TSX,
                    [
                        js::HIGHLIGHT_QUERY,
                        js::JSX_HIGHLIGHT_QUERY,
                        ts::HIGHLIGHTS_QUERY,
                    ]
                    .concat(),
                    "",
                ),
                Lang::TypeScript => (
                    ts::LANGUAGE_TYPESCRIPT,
                    [js::HIGHLIGHT_QUERY, ts::HIGHLIGHTS_QUERY].concat(),
                    "",
                ),
                Lang::Xml => (
                    tree_sitter_xml::LANGUAGE_XML,
                    tree_sitter_xml::XML_HIGHLIGHT_QUERY.into(),
                    "",
                ),
                Lang::Yaml => (
                    tree_sitter_yaml::LANGUAGE,
                    tree_sitter_yaml::HIGHLIGHTS_QUERY.into(),
                    "",
                ),
            },
            Grammar::PhpOnly => (
                tree_sitter_php::LANGUAGE_PHP_ONLY,
                tree_sitter_php::HIGHLIGHTS_QUERY.into(),
                "",
            ),
        };
        (lang.into(), hl, inj)
    }

    /// The highlight configuration, built the first time it is asked for.
    /// None if the grammar or its query fails to load (a test checks that
    /// none does).
    fn config(self) -> Option<&'static HighlightConfiguration> {
        alloc::install();
        CONFIGS
            .get(self.index())?
            .get_or_init(|| {
                let (lang, hl, inj) = self.parts();
                let name = match self {
                    Grammar::Lang(l) => format!("{l:?}"),
                    Grammar::PhpOnly => "PhpOnly".into(),
                };
                let mut c = HighlightConfiguration::new(lang, name.clone(), &hl, inj, "").ok()?;
                let names: Vec<&str> = NAMES.iter().map(|n| n.0).collect();
                c.configure(&names);
                if std::env::var_os(LOG_GRAMMARS).is_some() {
                    eprintln!("markaround: built grammar {name}");
                }
                Some(c)
            })
            .as_ref()
    }
}

/// Set (to anything), each grammar built is logged to stderr, as
/// `markaround: built grammar <name>`: scripts/budget-memory checks with it
/// that its Document built every grammar.
const LOG_GRAMMARS: &str = "MARKAROUND_LOG_GRAMMARS";

/// Each grammar's configuration, once built.
static CONFIGS: [OnceLock<Option<HighlightConfiguration>>; Grammar::COUNT] =
    [const { OnceLock::new() }; Grammar::COUNT];

const KOTLIN_QUERY: &str = include_str!("../queries/kotlin.scm");
const DIFF_QUERY: &str = include_str!("../queries/diff.scm");
const JSON_KEYS: &str = "\n(pair key: (_) @string.special.key)\n";

thread_local! {
    /// The parser and query cursors, reused between blocks.
    /// Made after [`alloc::install`], like every tree-sitter object.
    static HIGHLIGHTER: RefCell<Highlighter> = {
        alloc::install();
        RefCell::new(Highlighter::new())
    };
}

/// Whether highlighting `code` in `lang` would use only grammars already
/// built (once a block in each has been highlighted), so it builds none:
/// the grammar the code is parsed with, which for PHP depends on the code,
/// and every grammar the code may inject (an HTML page's scripts and
/// styles).
pub fn is_loaded(lang: Lang, code: &str) -> bool {
    let built = |g: Grammar| CONFIGS.get(g.index()).is_some_and(|c| c.get().is_some());
    built(grammar_for(lang, code)) && injections(lang, code).all(|l| built(Grammar::Lang(l)))
}

/// The languages `code` in `lang` may inject: those of its grammar's
/// injections query whose element appears in the code.
fn injections(lang: Lang, code: &str) -> impl Iterator<Item = Lang> + '_ {
    let tags: &[(&str, Lang)] = match lang {
        Lang::Html => &HTML_INJECTIONS,
        _ => &[],
    };
    tags.iter()
        .filter(|(tag, _)| {
            code.as_bytes()
                .windows(tag.len())
                .any(|w| w.eq_ignore_ascii_case(tag.as_bytes()))
        })
        .map(|t| t.1)
}

/// HTML's injections (its `injections.scm`): an element and its language.
const HTML_INJECTIONS: [(&str, Lang); 2] = [("<script", Lang::JavaScript), ("<style", Lang::Css)];

/// Highlight `code`, a fenced block's code in `lang`: sorted ranges that
/// don't overlap, each on char boundaries of `code`. Empty if the code
/// can't be parsed.
pub fn highlight(lang: Lang, code: &str) -> Vec<Highlight> {
    highlight_within(lang, code, Limits::default()).unwrap_or_default()
}

/// What may stop a highlight before it is done.
#[derive(Debug, Default, Clone, Copy)]
pub struct Limits<'a> {
    /// Stop once this is not zero (another thread sets it).
    pub cancel: Option<&'a AtomicUsize>,
    /// Stop once it is past this time. Checked while the highlights are
    /// found, not while the code is parsed: parsing is linear in the code,
    /// finding highlights is what a pathological query makes slow.
    pub deadline: Option<Instant>,
}

/// Why a highlight stopped before it was done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    Cancelled,
    TimedOut,
}

/// [`highlight`], stopping early within `limits`.
pub fn highlight_within(lang: Lang, code: &str, limits: Limits) -> Result<Vec<Highlight>, Stopped> {
    alloc::install();
    let Some(config) = grammar_for(lang, code).config() else {
        return Ok(vec![]);
    };
    HIGHLIGHTER.with(|h| {
        let Ok(mut h) = h.try_borrow_mut() else {
            return Ok(vec![]);
        };
        run(&mut h, config, code, limits)
    })
}

/// The grammar `code` in `lang` is parsed with.
fn grammar_for(lang: Lang, code: &str) -> Grammar {
    match lang {
        // A snippet without `<?php` is PHP code, not HTML around it.
        Lang::Php if !code.contains("<?") => Grammar::PhpOnly,
        l => Grammar::Lang(l),
    }
}

/// Events between looks at the clock.
const CLOCK_EVERY: usize = 64;

fn run(
    h: &mut Highlighter,
    config: &'static HighlightConfiguration,
    code: &str,
    limits: Limits,
) -> Result<Vec<Highlight>, Stopped> {
    let injected = |name: &str| Grammar::Lang(Lang::from_info(name)?).config();
    let stopped = |e: tree_sitter_highlight::Error| match e {
        tree_sitter_highlight::Error::Cancelled => Err(Stopped::Cancelled),
        _ => Ok(vec![]),
    };
    let cancelled = || {
        limits
            .cancel
            .is_some_and(|c| c.load(Ordering::Relaxed) != 0)
    };
    if cancelled() {
        return Err(Stopped::Cancelled);
    }
    let events = match h.highlight(config, code.as_bytes(), None, limits.cancel, injected) {
        Ok(events) => events,
        Err(e) => return stopped(e),
    };
    let mut out: Vec<Highlight> = vec![];
    // The innermost highlight with a role wins.
    let mut stack: Vec<Option<Role>> = vec![];
    for (i, e) in events.enumerate() {
        if i % CLOCK_EVERY == 0 {
            if cancelled() {
                return Err(Stopped::Cancelled);
            }
            if limits.deadline.is_some_and(|d| Instant::now() >= d) {
                return Err(Stopped::TimedOut);
            }
        }
        let e = match e {
            Ok(e) => e,
            Err(e) => return stopped(e),
        };
        match e {
            HighlightEvent::HighlightStart(hl) => {
                stack.push(NAMES.get(hl.0).and_then(|n| n.1));
            }
            HighlightEvent::HighlightEnd => {
                stack.pop();
            }
            HighlightEvent::Source { start, end } => {
                let Some(role) = stack.iter().rev().find_map(|r| *r) else {
                    continue;
                };
                if start >= end
                    || end > code.len()
                    || !code.is_char_boundary(start)
                    || !code.is_char_boundary(end)
                {
                    continue;
                }
                match out.last_mut() {
                    Some(last) if last.range.end == start && last.role == role => {
                        last.range.end = end;
                    }
                    _ => out.push(Highlight {
                        range: start..end,
                        role,
                    }),
                }
            }
        }
    }
    Ok(out)
}

/// tree-sitter's huge blocks (a MiB or more): how many were mapped from
/// the OS so far, and how many bytes of them are mapped still. For tests;
/// always (0, 0) off Unix.
#[doc(hidden)]
pub fn huge_blocks() -> (usize, usize) {
    #[cfg(unix)]
    return (alloc::made(), alloc::mapped_now());
    #[cfg(not(unix))]
    (0, 0)
}

/// Highlights `hl` of fenced block `f`'s code `code` (as
/// [`FencedCode::code_with`] built it), as Document ranges: each piece
/// of a highlight that lies on Document text, cut where the code's text
/// comes from the Document in pieces (quote and list prefixes between
/// lines). Spaces standing in for part of a tab have no Document text and
/// are left out. Empty if `code` is not what `f`'s pieces add up to (a
/// stale `code`), so a stale highlight never reaches the Document.
pub fn to_document(f: &FencedCode, code: &str, hl: &[Highlight]) -> Vec<(Range<usize>, Role)> {
    let total: usize = f
        .code
        .iter()
        .map(|p| match p {
            CodePiece::Slice(r) => r.len(),
            CodePiece::Spaces(n) => *n,
        })
        .sum();
    if total != code.len() {
        return vec![];
    }
    let mut out = vec![];
    let mut at = 0; // the code offset of the current piece
    let mut i = 0; // the first highlight that may reach it
    for p in &f.code {
        let len = match p {
            CodePiece::Slice(r) => r.len(),
            CodePiece::Spaces(n) => *n,
        };
        let piece = at..at + len;
        at += len;
        let CodePiece::Slice(doc) = p else { continue };
        while hl.get(i).is_some_and(|h| h.range.end <= piece.start) {
            i += 1;
        }
        for h in hl.get(i..).unwrap_or_default() {
            if h.range.start >= piece.end {
                break;
            }
            let (a, b) = (h.range.start.max(piece.start), h.range.end.min(piece.end));
            if a < b && code.is_char_boundary(a) && code.is_char_boundary(b) {
                out.push((
                    doc.start + (a - piece.start)..doc.start + (b - piece.start),
                    h.role,
                ));
            }
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests;
