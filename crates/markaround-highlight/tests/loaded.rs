//! A grammar counts as loaded only together with every grammar the code
//! would use: what an HTML page injects, and the PHP grammar the code
//! picks. In its own test binary, so no other test builds them first.

use markaround_highlight::{highlight, is_loaded, Lang};

#[test]
fn loaded_means_every_grammar_the_code_would_use() {
    let page = "<p>a</p>";
    let script = "<p>a</p><script>let a = 1;</script>";
    let style = "<STYLE>p { color: red; }</STYLE>";
    highlight(Lang::Html, page);
    assert!(is_loaded(Lang::Html, page));
    assert!(!is_loaded(Lang::Html, script), "JavaScript is not built");
    assert!(!is_loaded(Lang::Html, style), "CSS is not built");
    highlight(Lang::Html, script);
    assert!(is_loaded(Lang::Html, script));
    assert!(!is_loaded(Lang::Html, &format!("{script}{style}")));

    let tagged = "<?php echo 1; ?>";
    let bare = "echo 1;";
    highlight(Lang::Php, tagged);
    assert!(is_loaded(Lang::Php, tagged));
    assert!(!is_loaded(Lang::Php, bare), "bare PHP has its own grammar");
    highlight(Lang::Php, bare);
    assert!(is_loaded(Lang::Php, bare));
}
