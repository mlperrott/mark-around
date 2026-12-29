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
//!
//! *Settings…* (Cmd/Ctrl+,) opens the file as a Document, in Source Mode,
//! with a note on each setting (`GUIDE`) if it has none yet. Saving it
//! there puts the settings to use at once (`saved`).

use crate::paths::{write_whole, Durability};
use gpui_kit::{actions, App, Global, KeyBinding};
use std::path::{Path, PathBuf};

/// The settings file's name in the config directory.
const FILE: &str = "settings.conf";

actions!(markaround, [OpenSettings]);

/// The first line of `GUIDE`, by which it is known to be there.
const GUIDE_TITLE: &str = "# MarkAround settings";

/// What the settings are, at the top of the file once *Settings…* has been
/// used. Every line is a comment: the file's own settings follow. `KEYTIPS`
/// stands for this platform's default.
const GUIDE: &str = "\
# MarkAround settings
#
# One setting a line, as in the examples: without the # at the start, the
# line is in use. Save this file to put your changes to use.
# If two lines set the same thing, the last one is used.
#
# How the app is drawn: system, light or dark.
#   appearance = system
#
# The Ribbon: compact, classic, collapsed or hidden.
#   ribbon_display = compact
#
# The keys that show KeyTips, such as f10 or cmd-alt-k.
#   keytips_shortcut = KEYTIPS
#
# The folder pasted images are saved in, beside the Document.
#   attachments_folder = assets
#
# Whether Agents may read and change open Documents: on or off.
#   agents = on
#
# The Outline in new windows: shown or hidden.
#   outline_panel = hidden

";

pub(crate) fn bind_keys(cx: &mut App) {
    let keys = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };
    cx.bind_keys([KeyBinding::new(keys, OpenSettings, None)]);
}

/// Where the settings file is. `None` in tests, which never touch the
/// user's real settings (a test that saves passes its own path).
pub(crate) fn settings_path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    crate::paths::config_dir().map(|d| d.join(FILE))
}

/// The file's lines, each with its line ending, kept verbatim except for
/// the values set, and whether it began with a byte order mark (kept too).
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
            lines: lines(body.unwrap_or(text)),
        }
    }

    pub(crate) fn to_text(&self) -> String {
        let mut s = String::from(if self.bom { "\u{feff}" } else { "" });
        s.push_str(&self.lines.concat());
        s
    }

    /// The file's line ending: its first line's.
    fn newline(&self) -> &'static str {
        match self.lines.first().map(|l| ending(l)) {
            Some("\r\n") => "\r\n",
            _ => "\n",
        }
    }

    /// Add `more` lines after those there.
    fn extend(&mut self, more: impl IntoIterator<Item = String>) {
        let newline = self.newline();
        for line in more {
            if let Some(last) = self.lines.last_mut().filter(|l| ending(l).is_empty()) {
                last.push_str(newline);
            }
            self.lines.push(line);
        }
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

    /// Set `key` to `value`, in place if the file has it, else where the
    /// guide shows it, else at the end. A line at the end
    /// would win over the guide's, were that put to use by hand.
    pub(crate) fn set(&mut self, key: &str, value: &str) {
        let sets = |l: &String| entry(l).is_some_and(|(k, _)| k == key);
        let at = self
            .lines
            .iter()
            .rposition(sets)
            .or_else(|| self.lines.iter().position(|l| example(l) == Some(key)));
        match at {
            Some(i) => self.lines[i] = format!("{key} = {value}{}", ending(&self.lines[i])),
            None => self.extend([format!("{key} = {value}{}", self.newline())]),
        }
    }
}

/// The lines of `text`, each with its line ending.
fn lines(text: &str) -> Vec<String> {
    text.split_inclusive('\n').map(String::from).collect()
}

/// The line ending of `line`; empty for a last line without one.
fn ending(line: &str) -> &'static str {
    if line.ends_with("\r\n") {
        "\r\n"
    } else if line.ends_with('\n') {
        "\n"
    } else {
        ""
    }
}

/// The key a line of the guide shows an example of (`#   key = value`).
fn example(line: &str) -> Option<&str> {
    let (key, _) = line.strip_prefix("#   ")?.split_once(" = ")?;
    Some(key)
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
        write_whole(path, on_disk.to_text().as_bytes(), Durability::Synced)?;
        self.settings = on_disk;
        Ok(())
    }
}

/// Make sure the settings file is there with its `GUIDE`, and say where it
/// is. The settings the guide shows take their place in it, with the value
/// in use; what else the file holds is kept, after the guide.
fn with_guide(path: &Path) -> std::io::Result<()> {
    let has = read(path)?;
    if has.lines.iter().any(|l| l.trim() == GUIDE_TITLE) {
        return Ok(());
    }
    let guide = GUIDE
        .replace("KEYTIPS", crate::ribbon::default_keytips_shortcut())
        .replace('\n', has.newline());
    let shown = |l: &str| {
        let key = entry(l).map(|(k, _)| k);
        key.is_some() && guide.lines().any(|g| example(g) == key)
    };
    let mut guided = Settings {
        bom: has.bom,
        lines: lines(&guide),
    };
    guided.extend(has.lines.iter().filter(|l| !shown(l)).cloned());
    for (key, value) in has
        .lines
        .iter()
        .filter(|l| shown(l))
        .filter_map(|l| entry(l))
    {
        guided.set(key, value);
    }
    write_whole(path, guided.to_text().as_bytes(), Durability::Synced)
}

/// *Settings…*: open the settings file in a tab, as any file opens.
pub(crate) fn open(cx: &mut App) {
    let path = cx.default_global::<UserSettings>().path.clone();
    let Some(path) = path else {
        let why = "There is no home directory to keep the settings in.";
        crate::workspace::alert_anywhere("Cannot open the settings", why.into(), cx);
        return;
    };
    if let Err(e) = with_guide(&path) {
        let why = format!("{}: {e}", path.display());
        crate::workspace::alert_anywhere("Cannot open the settings", why, cx);
        return;
    }
    crate::workspace::open_as_source(path, cx);
}

/// The file at canonical path `path` is the settings file.
pub(crate) fn is_own(path: &Path, cx: &App) -> bool {
    let own = cx
        .try_global::<UserSettings>()
        .and_then(|s| s.path.as_deref());
    own.is_some_and(|own| {
        own.file_name() == path.file_name() && crate::lifecycle::canonical_path(own) == path
    })
}

/// The Document at `path` was saved: if it is the settings file, put what
/// it says to use. A KeyTips shortcut it no longer names still works until
/// the app quits.
pub(crate) fn saved(path: &Path, cx: &mut App) {
    if !is_own(&crate::lifecycle::canonical_path(path), cx) {
        return;
    }
    match read(path) {
        Ok(settings) => cx.global_mut::<UserSettings>().settings = settings,
        // Just written: only another program can have taken it away.
        Err(e) => return eprintln!("markaround: cannot read {}: {e}", path.display()),
    }
    crate::ribbon::rebind_keytips(cx);
    crate::appearance::apply(cx);
    cx.refresh_windows();
}

/// The settings in the file at `path`; none if there is no file.
fn read(path: &Path) -> std::io::Result<Settings> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Settings::parse(&text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(e),
    }
}

/// The value of `key` in the user's settings.
pub(crate) fn get(cx: &App, key: &str) -> Option<String> {
    cx.try_global::<UserSettings>()
        .and_then(|s| s.settings.get(key).map(String::from))
}

/// Set `key` for the user, save the file and redraw every window. A
/// failed save is said in the window last used; the choice still holds
/// until the app quits.
pub(crate) fn set(cx: &mut App, key: &str, value: &str) {
    let s = cx.default_global::<UserSettings>();
    if s.settings.get(key) == Some(value) {
        return;
    }
    if let Err(e) = s.set_and_save(key, value) {
        let at = s.path.as_deref().unwrap_or(Path::new(FILE)).display();
        let text =
            format!("The setting holds until MarkAround closes; {at} could not be saved: {e}");
        // Once the window that asked can be updated.
        cx.defer(move |cx| tell(text, cx));
    }
    cx.refresh_windows();
}

/// Say `text` in the window last used, or on stderr with none open.
fn tell(text: String, cx: &mut App) {
    match crate::agents::windows_by_use(cx).into_iter().next() {
        Some((_, ws)) => ws.update(cx, |ws, cx| ws.tell(text, cx)),
        None => eprintln!("markaround: {text}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Settings, UserSettings};

    /// The setting still holds, and the user hears that it will not last.
    #[gpui_kit::test]
    fn a_setting_that_can_not_be_saved_is_said(cx: &mut gpui_kit::TestAppContext) {
        use crate::ribbon::DisplayMode;
        let d = tempfile::tempdir().unwrap();
        // A file where its folder should be.
        std::fs::write(d.path().join("config"), "").unwrap();
        let path = d.path().join("config/settings.conf");
        crate::ribbon::init_for_tests(cx);
        cx.update(crate::bind_all_keys);
        cx.update(|cx| cx.set_global(UserSettings::load(Some(path))));
        let (ws, mut cx) = crate::test_support::open_workspace(cx, None, vec![]);
        cx.update(|_, cx| DisplayMode::Hidden.choose(cx));
        cx.run_until_parked();
        // Hidden again changes nothing, and says nothing over it.
        cx.update(|_, cx| DisplayMode::Hidden.choose(cx));
        cx.run_until_parked();
        let said = ws.read_with(&cx, |ws, _| ws.notice.text().map(str::to_owned));
        assert!(said.unwrap().contains("could not be saved"));
        cx.update(|_, cx| {
            assert_eq!(DisplayMode::current(cx), DisplayMode::Hidden);
            DisplayMode::Classic.choose(cx);
        });
    }

    /// *Settings…* opens the file in Source Mode, made with its guide if
    /// there is none, once; what the file held stays in use. Saving it
    /// puts a change to use at once.
    #[gpui_kit::test]
    fn settings_open_as_a_document_and_apply_when_saved(cx: &mut gpui_kit::TestAppContext) {
        use crate::appearance::{self, Appearance};
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("settings.conf");
        std::fs::write(
            &path,
            "ribbon_display = hidden\nother = 1\nribbon_display = classic\n",
        )
        .unwrap();
        crate::ribbon::init_for_tests(cx);
        cx.update(|cx| {
            cx.set_global(UserSettings::load(Some(path.clone())));
            crate::bind_all_keys(cx);
            crate::app_menu::init(cx);
        });
        let (ws, mut vcx) = crate::test_support::open_workspace(cx, None, vec![]);
        for _ in 0..2 {
            vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
                "cmd-,"
            } else {
                "ctrl-,"
            });
            vcx.run_until_parked();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches(super::GUIDE_TITLE).count(), 1);
        // The setting in use is in the guide's place for it, once, so an
        // example put to use is never overruled by a line further down.
        assert!(text.ends_with("\n\nother = 1\n"), "{text}");
        assert!(text.contains("hidden.\nribbon_display = classic\n#\n"));
        assert_eq!(text.matches("ribbon_display").count(), 1);
        assert_eq!(
            Settings::parse(&text).get("ribbon_display"),
            Some("classic")
        );
        assert!(!text.contains("KEYTIPS"));
        // The guide sets nothing.
        assert_eq!(Settings::parse(&text).get("appearance"), None);
        let e = ws.read_with(&vcx, |ws, _| {
            assert_eq!(ws.editors().count(), 1, "one tab, however often asked");
            ws.active_editor().cloned().unwrap()
        });
        assert_eq!(appearance::appearance(), Appearance::Light);
        e.update(&mut vcx, |e, cx| {
            assert_eq!(e.view.mode, crate::live::ViewMode::Source);
            // Settings are not Markdown: a `#` is no heading.
            assert_eq!(e.line_view(0).runs.len(), 1);
            let shown = "#   appearance = system";
            let at = e.buffer.text().find(shown).unwrap();
            assert!(e.replace_range(at..at + shown.len(), "appearance = dark", true));
            e.save(cx);
        });
        vcx.run_until_parked();
        assert_eq!(appearance::appearance(), Appearance::Dark);
    }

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

    /// A setting made in the app goes where the guide shows it, where one
    /// the user puts to use by hand would be.
    #[test]
    fn a_new_setting_goes_in_the_guides_place() {
        let mut s = Settings::parse("# About a.\n#   a = 1\n#\n# Mine: b = 2\nc = 3\n");
        s.set("a", "5");
        s.set("b", "6");
        assert_eq!(
            s.to_text(),
            "# About a.\na = 5\n#\n# Mine: b = 2\nc = 3\nb = 6\n"
        );
    }

    /// Found by the Codex review: the guide, and a setting made in the app,
    /// gave the whole file LF line endings and a final one.
    #[test]
    fn the_files_line_endings_are_kept() {
        let mut s = Settings::parse("# a\r\nx = 1\r\n# b\ny = 2");
        s.set("y", "3");
        assert_eq!(s.to_text(), "# a\r\nx = 1\r\n# b\ny = 3");
        s.set("x", "4");
        s.set("z", "5");
        assert_eq!(s.to_text(), "# a\r\nx = 4\r\n# b\ny = 3\r\nz = 5\r\n");
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("settings.conf");
        std::fs::write(&path, "# mine\r\nappearance = dark\r\nother = 1").unwrap();
        super::with_guide(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(super::GUIDE_TITLE));
        assert!(text.contains("\r\nappearance = dark\r\n"));
        assert!(text.ends_with("\r\n# mine\r\nother = 1"));
        assert_eq!(text.matches('\n').count(), text.matches("\r\n").count());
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
}
