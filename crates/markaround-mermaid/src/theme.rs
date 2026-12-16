//! The app's Theme, as merman's: a theme document made from a few of the
//! app's colours, which merman derives the rest from, fixing contrast.

use crate::Fonts;
use merman::theme::{Appearance, Color, ThemeCompiler, ThemePrecedence, ThemeSelection};

/// An opaque colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    fn hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.0, self.1, self.2)
    }
}

/// The colours a Diagram is drawn in, unless its source picks a theme.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Theme {
    pub dark: bool,
    /// Behind the Diagram.
    pub canvas: Rgb,
    /// Boxes.
    pub surface: Rgb,
    /// Groups of boxes.
    pub container: Rgb,
    pub text: Rgb,
    pub muted: Rgb,
    pub border: Rgb,
    pub connector: Rgb,
    pub accent: Rgb,
    /// Notes.
    pub callout: Rgb,
    pub success: Rgb,
    pub warning: Rgb,
    pub danger: Rgb,
}

impl Theme {
    pub(crate) fn selection(&self, fonts: &Fonts) -> Result<ThemeSelection, String> {
        let family = |f: &str, generic: &str| {
            let f: String = f.chars().filter(|c| !c.is_control()).collect();
            let f = f.replace('\\', "\\\\").replace('"', "\\\"");
            format!("[\"{f}\", \"{generic}\"]")
        };
        let json = format!(
            r#"{{
  "schema_version": 2,
  "extends": "studio",
  "typography": {{ "sans": {sans}, "mono": {mono}, "base_size_px": 14 }},
  "form": {{ "elevation": "flat", "radius": 6 }},
  "appearances": {{ "{layer}": {{
    "seed": {{
      "canvas": "{canvas}", "surface": "{surface}", "ink": "{text}", "accent": "{accent}",
      "callout": "{callout}", "info": "{accent}", "success": "{success}",
      "warn": "{warning}", "danger": "{danger}"
    }},
    "roles": {{
      "surface.container": "{container}", "stroke.border": "{border}",
      "stroke.connector": "{connector}", "text.muted": "{muted}", "text.callout": "{text}",
      "text.title": "{text}"
    }}
  }} }}
}}"#,
            sans = family(&fonts.sans, "sans-serif"),
            mono = family(&fonts.mono, "monospace"),
            layer = if self.dark { "dark" } else { "light" },
            canvas = self.canvas.hex(),
            surface = self.surface.hex(),
            container = self.container.hex(),
            text = self.text.hex(),
            muted = self.muted.hex(),
            border = self.border.hex(),
            connector = self.connector.hex(),
            accent = self.accent.hex(),
            callout = self.callout.hex(),
            success = self.success.hex(),
            warning = self.warning.hex(),
            danger = self.danger.hex(),
        );
        let appearance = if self.dark {
            Appearance::Dark
        } else {
            Appearance::Light
        };
        let theme = ThemeCompiler::new()
            .with_auto_fix_contrast(true)
            .compile_json(json.as_bytes(), Some(appearance))
            .map_err(|e| format!("The diagram's colours could not be set: {e}"))?;
        let Rgb(r, g, b) = self.canvas;
        Ok(ThemeSelection::compiled(theme)
            // The source's own theme wins, as on GitHub.
            .with_precedence(ThemePrecedence::Source)
            .with_background(Color::rgb(r, g, b)))
    }
}
