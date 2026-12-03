//! The monochrome Critter (assets/icon-mono.svg) is the app icon's drawing
//! (assets/icon.svg) without its tile, in `currentColor`: a change to one
//! must be made to the other.

const ICON: &str = include_str!("../../../assets/icon.svg");
const MONO: &str = include_str!("../../../assets/icon-mono.svg");

/// The `<g>` element that holds the drawing, comments dropped.
fn drawing(svg: &str) -> String {
    let start = svg.find("<g ").unwrap_or_default();
    let end = svg.rfind("</g>").map_or(svg.len(), |i| i + 4);
    svg.get(start..end).unwrap_or_default().to_string()
}

#[test]
fn the_monochrome_critter_is_the_icon_in_current_color() {
    let icon = drawing(ICON);
    assert!(
        icon.contains("#ffffff"),
        "the icon draws in white on its tile"
    );
    assert_eq!(
        drawing(MONO),
        icon.replace("#ffffff", "currentColor"),
        "assets/icon-mono.svg differs from assets/icon.svg"
    );
    assert!(
        !MONO.contains("<rect"),
        "the monochrome variant has no tile"
    );
}
