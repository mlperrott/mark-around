//! Every compiled-in grammar loads, its queries compile, and it colours a
//! small sample. In its own test binary, so the unit tests can see a
//! grammar load lazily.

use markaround_highlight::{highlight, is_loaded, Lang};

#[test]
fn every_grammar_loads_and_highlights() {
    for lang in Lang::ALL {
        assert!(!is_loaded(lang, ""), "{lang:?} loaded before use");
    }
    for (lang, sample) in [
        (Lang::Bash, "echo \"hi\" # c\n"),
        (Lang::C, "int main(void) { return 0; }\n"),
        (Lang::Cpp, "class A { public: int x; };\n"),
        (Lang::CSharp, "class A { int X = 1; }\n"),
        (Lang::Css, "a { color: red; }\n"),
        (Lang::Diff, "-a\n+b\n"),
        (Lang::Dockerfile, "FROM alpine\nRUN echo hi\n"),
        (Lang::Go, "package main\nfunc main() {}\n"),
        (Lang::Html, "<p class=\"a\">x</p>\n"),
        (Lang::Java, "class A { void f() {} }\n"),
        (Lang::JavaScript, "const x = <A b=\"c\" />;\n"),
        (Lang::Json, "{\"a\": 1}\n"),
        (Lang::Kotlin, "fun main() { val x = \"a\" }\n"),
        (Lang::Lua, "local x = 1\n"),
        (Lang::Make, "all:\n\techo hi\n"),
        (Lang::Php, "echo 'a';\n"),
        (Lang::Python, "def f(): pass\n"),
        (Lang::Ruby, "def f; end\n"),
        (Lang::Rust, "fn f() {}\n"),
        (Lang::Sql, "SELECT a FROM b;\n"),
        (Lang::Swift, "let x = 1\n"),
        (Lang::Toml, "a = \"b\"\n"),
        (Lang::Tsx, "const x: number = <A />;\n"),
        (Lang::TypeScript, "let x: number = 1;\n"),
        (Lang::Xml, "<a b=\"c\"/>\n"),
        (Lang::Yaml, "a: 1\n"),
    ] {
        let hl = highlight(lang, sample);
        assert!(
            is_loaded(lang, sample),
            "{lang:?}: its grammar or query failed to load"
        );
        assert!(
            !hl.is_empty(),
            "{lang:?}: nothing highlighted in {sample:?}"
        );
    }
}
