//! The monospace family for code: Source mode, code spans and code blocks.
//!
//! No one family is installed everywhere, and a missing family falls back
//! to a proportional face, so the family is chosen once from the fonts the
//! platform reports. GPUI's `FontFallbacks` only supplies glyphs a found
//! font lacks; it does not stand in for a missing family.

use gpui_kit::{SharedString, TextSystem};
use std::sync::OnceLock;

/// The platforms whose monospace families differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Platform {
    MacOs,
    Windows,
    Linux,
}

impl Platform {
    const CURRENT: Platform = if cfg!(target_os = "macos") {
        Platform::MacOs
    } else if cfg!(target_os = "windows") {
        Platform::Windows
    } else {
        Platform::Linux
    };

    /// Monospace families in order of preference; the last is the one to
    /// name when none is reported installed.
    fn candidates(self) -> &'static [&'static str] {
        match self {
            // Menlo ships with every supported macOS. SF Mono is not
            // addressable by family name outside Apple's own apps.
            Platform::MacOs => &["Menlo", "Monaco"],
            // Cascadia Mono ships with Windows 11; Consolas with every
            // Windows since Vista.
            Platform::Windows => &["Cascadia Mono", "Consolas"],
            Platform::Linux => &[
                "DejaVu Sans Mono",
                "Noto Sans Mono",
                "Liberation Mono",
                "Ubuntu Mono",
            ],
        }
    }
}

/// The first of `platform`'s candidates in `available`, else its default.
fn choose(platform: Platform, available: &[String]) -> &'static str {
    let candidates = platform.candidates();
    candidates
        .iter()
        .copied()
        .find(|c| available.iter().any(|n| n == c))
        .or_else(|| match platform {
            // Consolas is always there, even when the list misses it.
            Platform::Windows => candidates.last().copied(),
            Platform::MacOs | Platform::Linux => candidates.first().copied(),
        })
        .unwrap_or("monospace")
}

/// The monospace family for code on this platform, chosen on first use.
pub(crate) fn code_family(text_system: &TextSystem) -> SharedString {
    static FAMILY: OnceLock<SharedString> = OnceLock::new();
    FAMILY
        .get_or_init(|| choose(Platform::CURRENT, &text_system.all_font_names()).into())
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn macos_prefers_menlo() {
        let fonts = names(&["Helvetica", "Menlo", "Monaco", "SF Mono"]);
        assert_eq!(choose(Platform::MacOs, &fonts), "Menlo");
        assert_eq!(choose(Platform::MacOs, &names(&["Monaco"])), "Monaco");
        assert_eq!(choose(Platform::MacOs, &[]), "Menlo");
    }

    #[test]
    fn windows_prefers_cascadia_then_consolas() {
        let win11 = names(&["Arial", "Cascadia Mono", "Consolas"]);
        assert_eq!(choose(Platform::Windows, &win11), "Cascadia Mono");
        let win10 = names(&["Arial", "Consolas", "Courier New"]);
        assert_eq!(choose(Platform::Windows, &win10), "Consolas");
        assert_eq!(choose(Platform::Windows, &[]), "Consolas");
    }

    #[test]
    fn linux_prefers_dejavu_then_other_monospace() {
        let fonts = names(&["DejaVu Sans", "DejaVu Sans Mono", "Noto Sans Mono"]);
        assert_eq!(choose(Platform::Linux, &fonts), "DejaVu Sans Mono");
        let fonts = names(&["Noto Sans", "Liberation Mono"]);
        assert_eq!(choose(Platform::Linux, &fonts), "Liberation Mono");
        assert_eq!(choose(Platform::Linux, &[]), "DejaVu Sans Mono");
    }

    #[test]
    fn a_proportional_family_is_never_chosen() {
        let fonts = names(&["DejaVu Sans", "Helvetica", "Arial", "Noto Sans"]);
        for platform in [Platform::MacOs, Platform::Windows, Platform::Linux] {
            assert!(platform.candidates().contains(&choose(platform, &fonts)));
        }
    }
}
