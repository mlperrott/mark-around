//! The monospace family for code: Source mode, code spans and code blocks.
//!
//! No one family is installed everywhere, and a missing family falls back
//! to a proportional face, so the family is chosen once by asking the
//! platform for each candidate in turn. Listing every installed family
//! instead costs hundreds of milliseconds on macOS and Windows, which the
//! cold-start budget (PRD §3) cannot afford. GPUI's `FontFallbacks` only
//! supplies glyphs a found font lacks; it does not stand in for a missing
//! family.

use gpui_kit::{font, SharedString, TextSystem};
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

    /// Monospace families in order of preference.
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

    /// The family to name when no candidate is found installed.
    fn default_family(self) -> &'static str {
        match self {
            Platform::MacOs => "Menlo",
            // Consolas is always there, even when a probe misses it.
            Platform::Windows => "Consolas",
            Platform::Linux => "DejaVu Sans Mono",
        }
    }
}

/// The first of `platform`'s candidates that is `installed`, else its
/// default. Stops asking at the first one found.
fn choose(platform: Platform, mut installed: impl FnMut(&str) -> bool) -> &'static str {
    platform
        .candidates()
        .iter()
        .copied()
        .find(|c| installed(c))
        .unwrap_or_else(|| platform.default_family())
}

/// Whether `family` is installed: GPUI resolves a missing family to one of
/// its fallbacks, whose cached font names a different family.
fn installed(text_system: &TextSystem, family: &str) -> bool {
    let id = text_system.resolve_font(&font(SharedString::from(family.to_string())));
    text_system
        .get_font_for_id(id)
        .is_some_and(|f| f.family.as_ref() == family)
}

/// The monospace family for code on this platform, chosen on first use.
pub(crate) fn code_family(text_system: &TextSystem) -> SharedString {
    static FAMILY: OnceLock<SharedString> = OnceLock::new();
    FAMILY
        .get_or_init(|| choose(Platform::CURRENT, |f| installed(text_system, f)).into())
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The family chosen when exactly the families in `fonts` are installed.
    fn pick(platform: Platform, fonts: &[&str]) -> &'static str {
        choose(platform, |f| fonts.contains(&f))
    }

    #[test]
    fn macos_prefers_menlo() {
        let fonts = ["Helvetica", "Menlo", "Monaco", "SF Mono"];
        assert_eq!(pick(Platform::MacOs, &fonts), "Menlo");
        assert_eq!(pick(Platform::MacOs, &["Monaco"]), "Monaco");
        assert_eq!(pick(Platform::MacOs, &[]), "Menlo");
    }

    #[test]
    fn windows_prefers_cascadia_then_consolas() {
        let win11 = ["Arial", "Cascadia Mono", "Consolas"];
        assert_eq!(pick(Platform::Windows, &win11), "Cascadia Mono");
        let win10 = ["Arial", "Consolas", "Courier New"];
        assert_eq!(pick(Platform::Windows, &win10), "Consolas");
        assert_eq!(pick(Platform::Windows, &[]), "Consolas");
    }

    #[test]
    fn linux_prefers_dejavu_then_other_monospace() {
        let fonts = ["DejaVu Sans", "DejaVu Sans Mono", "Noto Sans Mono"];
        assert_eq!(pick(Platform::Linux, &fonts), "DejaVu Sans Mono");
        let fonts = ["Noto Sans", "Liberation Mono"];
        assert_eq!(pick(Platform::Linux, &fonts), "Liberation Mono");
        assert_eq!(pick(Platform::Linux, &[]), "DejaVu Sans Mono");
    }

    #[test]
    fn a_proportional_family_is_never_chosen() {
        let fonts = ["DejaVu Sans", "Helvetica", "Arial", "Noto Sans"];
        for platform in [Platform::MacOs, Platform::Windows, Platform::Linux] {
            assert!(platform.candidates().contains(&pick(platform, &fonts)));
        }
    }

    /// The default is named explicitly, not taken from a slice end, so
    /// adding a candidate cannot move it.
    #[test]
    fn each_default_is_a_candidate() {
        for platform in [Platform::MacOs, Platform::Windows, Platform::Linux] {
            assert!(platform.candidates().contains(&platform.default_family()));
        }
    }

    /// Each probe is a platform font lookup: stop at the first found
    /// rather than listing every installed family (PRD §3 cold start).
    #[test]
    fn probing_stops_at_the_first_installed_candidate() {
        let mut asked = Vec::new();
        let chosen = choose(Platform::Linux, |f| {
            asked.push(f.to_string());
            f == "Noto Sans Mono"
        });
        assert_eq!(chosen, "Noto Sans Mono");
        assert_eq!(asked, ["DejaVu Sans Mono", "Noto Sans Mono"]);
    }

    /// Code text names its family only through `code_family`: a family
    /// written elsewhere is missing on some platform (the bug in #64).
    #[test]
    fn no_monospace_family_outside_this_module() {
        let mut names: Vec<String> = [Platform::MacOs, Platform::Windows, Platform::Linux]
            .iter()
            .flat_map(|p| p.candidates().iter().map(|f| f.to_lowercase()))
            .collect();
        names.extend(
            [
                "Courier",
                "Courier New",
                "SF Mono",
                "Cascadia Code",
                "JetBrains Mono",
                "Fira Code",
                "Source Code Pro",
                "IBM Plex Mono",
                "ui-monospace",
                "monospace",
            ]
            .map(str::to_lowercase),
        );
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let this = src.join("code_font.rs");
        let mut files = vec![src];
        let mut found = vec![];
        while let Some(p) = files.pop() {
            if p.is_dir() {
                files.extend(std::fs::read_dir(&p).unwrap().map(|e| e.unwrap().path()));
                continue;
            }
            if p.extension().is_none_or(|e| e != "rs") || p == this {
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap();
            for (n, line) in text.lines().enumerate() {
                if line.trim_start().starts_with("//") {
                    continue;
                }
                let lower = line.to_lowercase();
                if names.iter().any(|f| lower.contains(&format!("\"{f}\""))) {
                    found.push(format!("{}:{}: {}", p.display(), n + 1, line.trim()));
                }
            }
        }
        assert!(
            found.is_empty(),
            "monospace families outside code_font.rs:\n{}",
            found.join("\n")
        );
    }
}
