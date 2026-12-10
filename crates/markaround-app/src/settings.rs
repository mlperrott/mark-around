//! The per-user settings file: choices that follow the user across
//! launches and windows (the Ribbon Display Mode, the KeyTips shortcut,
//! the Appearance).
//!
//! The file is plain `key = value` lines in the platform's config
//! directory (`settings_path`). Lines this version does not know, and
//! comments, are kept as they are when a value is saved, so an older or
//! newer MarkAround sharing the file loses nothing. A value that does not
//! parse is ignored and its default used.
//!
//! The settings live in a GPUI Global, `UserSettings`; every window reads
//! it, and `set` saves the file and redraws every window. A save reads
//! the file again and changes only the key set, so an edit made meanwhile
//! by hand or by another MarkAround is kept; a file that exists but cannot
//! be read is never overwritten.

use gpui_kit::{App, Global};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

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

/// The file's lines, kept verbatim except for the values set, and
/// whether it began with a byte order mark (kept too).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Settings {
    bom: bool,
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
        let body = text.strip_prefix('\u{feff}');
        Self {
            bom: body.is_some(),
            lines: body.unwrap_or(text).lines().map(String::from).collect(),
        }
    }

    pub(crate) fn to_text(&self) -> String {
        let mut s = String::from(if self.bom { "\u{feff}" } else { "" });
        s.push_str(&self.lines.join("\n"));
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
        let settings = match path.as_deref().map(read) {
            Some(Ok(s)) => s,
            Some(Err(e)) => {
                if let Some(p) = &path {
                    eprintln!("markaround: cannot read {}: {e}", p.display());
                }
                Settings::default()
            }
            None => Settings::default(),
        };
        Self { settings, path }
    }

    /// Set `key` to `value` and save it: the file is read again and only
    /// `key` changed in it, so what others wrote meanwhile is kept (and
    /// read in). A file that exists but cannot be read is left alone, and
    /// the error returned; the value still holds in memory.
    pub(crate) fn set_and_save(&mut self, key: &str, value: &str) -> std::io::Result<()> {
        self.settings.set(key, value);
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut on_disk = read(path)?;
        on_disk.set(key, value);
        write_atomically(path, &on_disk.to_text())?;
        self.settings = on_disk;
        Ok(())
    }
}

/// The settings in the file at `path`; none if there is no file.
fn read(path: &Path) -> std::io::Result<Settings> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Settings::parse(&text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(e),
    }
}

/// Write `text` to `path` whole: to a temporary file of this process's
/// own, synced, then renamed over it, so a crash never leaves half a file
/// and two MarkArounds saving at once never write into one temporary
/// file. The temporary file is removed if anything fails.
fn write_atomically(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = tmp_path(path);
    let written = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        // Best effort: the write's own error is the one to report.
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// A temporary file next to `path`, unique to this process and save.
fn tmp_path(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.{n}.tmp", std::process::id()));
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
    if let Err(e) = s.set_and_save(key, value) {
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
        u.set_and_save("ribbon_display", "classic").unwrap();
        let back = UserSettings::load(Some(path.clone()));
        assert_eq!(back.settings.get("ribbon_display"), Some("classic"));
        // No temporary file is left behind.
        let left: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, vec![std::ffi::OsString::from("settings.conf")]);
    }

    /// A save changes only its own key in the file as it is now: what
    /// another MarkAround or the user wrote since it was read is kept.
    #[test]
    fn a_save_keeps_what_others_wrote_meanwhile() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("settings.conf");
        std::fs::write(&path, "ribbon_display = classic\n").unwrap();
        let mut a = UserSettings::load(Some(path.clone()));
        let mut b = UserSettings::load(Some(path.clone()));
        b.set_and_save("keytips_shortcut", "f9").unwrap();
        std::fs::write(
            &path,
            std::fs::read_to_string(&path).unwrap() + "# by hand\n",
        )
        .unwrap();
        a.set_and_save("ribbon_display", "collapsed").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "ribbon_display = collapsed\nkeytips_shortcut = f9\n# by hand\n"
        );
        // And the saver now sees them too.
        assert_eq!(a.settings.get("keytips_shortcut"), Some("f9"));
    }

    /// A file that exists but cannot be read is not overwritten.
    #[test]
    fn an_unreadable_file_is_not_overwritten() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("settings.conf");
        // Not UTF-8: it exists, but does not read as text.
        std::fs::write(&path, b"ribbon_display = classic\n\xff\n").unwrap();
        let mut u = UserSettings::load(Some(path.clone()));
        assert!(u.set_and_save("ribbon_display", "collapsed").is_err());
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"ribbon_display = classic\n\xff\n"
        );
        // The choice still holds for this run.
        assert_eq!(u.settings.get("ribbon_display"), Some("collapsed"));
    }

    /// A byte order mark (Windows editors write one) is not part of the
    /// first key, and is kept on save.
    #[test]
    fn a_byte_order_mark_is_not_part_of_the_first_key() {
        let s = Settings::parse("\u{feff}ribbon_display = classic\n");
        assert_eq!(s.get("ribbon_display"), Some("classic"));
        assert_eq!(s.to_text(), "\u{feff}ribbon_display = classic\n");
    }

    #[test]
    fn temporary_files_are_unique() {
        let p = std::path::Path::new("/x/settings.conf");
        assert_ne!(super::tmp_path(p), super::tmp_path(p));
    }
}
