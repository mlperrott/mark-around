//! The per-user settings file: choices that follow the user across
//! launches and windows (the Ribbon Display Mode, the KeyTips shortcut).
//!
//! The file is plain `key = value` lines in the platform's config
//! directory (`settings_path`). Lines this version does not know, and
//! comments, are kept as they are when a value is saved, so an older or
//! newer MarkAround sharing the file loses nothing. A value that does not
//! parse is ignored and its default used.
//!
//! The settings live in a GPUI Global, `UserSettings`; every window reads
//! it, and `set` saves the file and redraws every window.

use gpui_kit::{App, Global};
use std::path::{Path, PathBuf};

/// The settings file's name in the config directory.
const FILE: &str = "settings.conf";

/// The per-user config directory: `$XDG_CONFIG_HOME/markaround` (or
/// `~/.config/markaround`) on Linux and BSD, `~/Library/Application
/// Support/MarkAround` on macOS, `%APPDATA%\MarkAround` on Windows.
fn config_dir() -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(target_os = "windows") {
        return env("APPDATA").map(|d| d.join("MarkAround"));
    }
    if cfg!(target_os = "macos") {
        return env("HOME").map(|h| h.join("Library/Application Support/MarkAround"));
    }
    env("XDG_CONFIG_HOME")
        .or_else(|| env("HOME").map(|h| h.join(".config")))
        .map(|d| d.join("markaround"))
}

/// Where the settings file is. `None` in tests, which never touch the
/// user's real settings (a test that saves passes its own path).
pub(crate) fn settings_path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    config_dir().map(|d| d.join(FILE))
}

/// The file's lines, kept verbatim except for the values set.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Settings {
    lines: Vec<String>,
}

/// A line's key and value, if it is a `key = value` line.
fn entry(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.starts_with('#') {
        return None;
    }
    let (k, v) = line.split_once('=')?;
    Some((k.trim(), v.trim()))
}

impl Settings {
    pub(crate) fn parse(text: &str) -> Self {
        Self {
            lines: text.lines().map(String::from).collect(),
        }
    }

    pub(crate) fn to_text(&self) -> String {
        let mut s = self.lines.join("\n");
        s.push('\n');
        s
    }

    /// The value of `key`: the last line that sets it wins.
    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.lines
            .iter()
            .rev()
            .filter_map(|l| entry(l))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v)
    }

    /// Set `key` to `value`, in place if the file has it, else at the end.
    pub(crate) fn set(&mut self, key: &str, value: &str) {
        let line = format!("{key} = {value}");
        match self
            .lines
            .iter()
            .rposition(|l| entry(l).is_some_and(|(k, _)| k == key))
        {
            Some(i) => self.lines[i] = line,
            None => self.lines.push(line),
        }
    }
}

/// The user's settings and the file they came from (`None`: not saved).
#[derive(Default)]
pub(crate) struct UserSettings {
    pub(crate) settings: Settings,
    path: Option<PathBuf>,
}

impl Global for UserSettings {}

impl UserSettings {
    /// Read the settings at `path`. A missing file is no settings; an
    /// unreadable one is reported and its defaults used.
    pub(crate) fn load(path: Option<PathBuf>) -> Self {
        let settings = match path.as_deref().map(std::fs::read_to_string) {
            Some(Ok(text)) => Settings::parse(&text),
            Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => {
                if let Some(p) = &path {
                    eprintln!("markaround: cannot read {}: {e}", p.display());
                }
                Settings::default()
            }
            _ => Settings::default(),
        };
        Self { settings, path }
    }

    /// Write the file whole, through a temporary file renamed over it, so
    /// a crash never leaves half a file.
    fn save(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = tmp_path(path);
        std::fs::write(&tmp, self.settings.to_text())?;
        std::fs::rename(&tmp, path)
    }
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".tmp");
    path.with_file_name(name)
}

/// The value of `key` in the user's settings.
pub(crate) fn get(cx: &App, key: &str) -> Option<String> {
    cx.try_global::<UserSettings>()
        .and_then(|s| s.settings.get(key).map(String::from))
}

/// Set `key` for the user, save the file and redraw every window. A
/// failed save is reported; the choice still holds until the app quits.
pub(crate) fn set(cx: &mut App, key: &str, value: &str) {
    let s = cx.default_global::<UserSettings>();
    if s.settings.get(key) == Some(value) {
        return;
    }
    s.settings.set(key, value);
    if let Err(e) = s.save() {
        let at = s.path.as_deref().map(Path::display);
        eprintln!("markaround: cannot save settings to {at:?}: {e}");
    }
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use super::{Settings, UserSettings};

    #[test]
    fn unknown_lines_and_comments_survive_a_set() {
        let mut s = Settings::parse("# mine\nother = 1\nribbon_display = classic\n\n");
        assert_eq!(s.get("ribbon_display"), Some("classic"));
        s.set("ribbon_display", "collapsed");
        s.set("new_key", "x");
        assert_eq!(
            s.to_text(),
            "# mine\nother = 1\nribbon_display = collapsed\n\nnew_key = x\n"
        );
        assert_eq!(Settings::parse("# k = v\n").get("k"), None);
        assert_eq!(Settings::parse("k = a\nk=b").get("k"), Some("b"));
    }

    #[test]
    fn settings_are_saved_and_read_back() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("deeper").join("settings.conf");
        let mut u = UserSettings::load(Some(path.clone()));
        assert_eq!(u.settings, Settings::default());
        u.settings.set("ribbon_display", "classic");
        u.save().unwrap();
        let back = UserSettings::load(Some(path.clone()));
        assert_eq!(back.settings.get("ribbon_display"), Some("classic"));
        assert!(!super::tmp_path(&path).exists());
    }
}
