//! The folders made for pasted images, and taking them away again when
//! the image is not inserted.

use super::*;

/// The file a paste of image data wrote, and the folders it made for it
/// (the attachments folder, and any missing above it), deepest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Written {
    pub(super) file: PathBuf,
    pub(super) made: Vec<PathBuf>,
}

/// Take away each file of `written` again, then each folder made for them
/// while it is empty: one that holds anything else (another paste's image,
/// say) is kept, as is every folder that was there before. Every file
/// goes first, so a folder one paste made is not kept for the image of
/// another in the same batch. Best effort: the image is still on the
/// clipboard.
pub(super) fn remove_written(written: &[Written]) {
    settle_written(written, written);
}

/// The folders made for pastes not settled yet (inserted or refused), with
/// how many such pastes own each. A paste that writes into one of them
/// owns it too, though another paste made it: the folder is taken away
/// only once the last of its pastes settles, refused, so two refused
/// pastes never leave it behind whichever is cleaned up first.
static UNSETTLED: std::sync::Mutex<Vec<(PathBuf, usize)>> = std::sync::Mutex::new(Vec::new());

fn unsettled() -> std::sync::MutexGuard<'static, Vec<(PathBuf, usize)>> {
    UNSETTLED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Count `w` as an owner of the folders it made, and of each unsettled
/// folder above its file that another paste made, adding those to its
/// `made` (deepest first).
pub(super) fn own_folders(w: &mut Written) {
    let mut table = unsettled();
    for d in &w.made {
        match table.iter_mut().find(|(p, _)| p == d) {
            Some((_, n)) => *n += 1,
            None => table.push((d.clone(), 1)),
        }
    }
    let Some(parent) = w.file.parent() else {
        return;
    };
    for a in parent.ancestors() {
        if w.made.iter().any(|d| d == a) {
            continue;
        }
        if let Some((_, n)) = table.iter_mut().find(|(p, _)| p == a) {
            *n += 1;
            w.made.push(a.to_path_buf());
        }
    }
    w.made
        .sort_by_key(|d| std::cmp::Reverse(d.components().count()));
}

/// Settle the pastes `all`, of which `removed` were not inserted: take
/// away each file of `removed`, then each folder they own that no
/// unsettled paste still owns, while it is empty. One that holds anything
/// else (an inserted image, say) is kept, as is every folder that was
/// there before. Every file goes first, so a folder one paste made is not
/// kept for the image of another in the same batch. Best effort: the image
/// is still on the clipboard.
pub(super) fn settle_written(all: &[Written], removed: &[Written]) {
    for w in removed {
        let _ = std::fs::remove_file(&w.file);
    }
    let mut free = vec![];
    {
        let mut table = unsettled();
        for d in all.iter().flat_map(|w| &w.made) {
            if let Some(i) = table.iter().position(|(p, _)| p == d) {
                table[i].1 -= 1;
                if table[i].1 == 0 {
                    table.swap_remove(i);
                }
            }
        }
        // Only a folder no paste still waits on: one owned by a paste
        // not settled yet stays for it.
        for d in removed.iter().flat_map(|w| &w.made) {
            if !table.iter().any(|(p, _)| p == d) && !free.contains(d) {
                free.push(d.clone());
            }
        }
    }
    free.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    remove_empty(&free);
}

/// Remove each of `dirs`, deepest first, while it is empty: `remove_dir`
/// never removes a folder with anything in it. Only a real folder: on
/// Windows `remove_dir` also takes away a symlink or junction to a folder,
/// however full, so one put in a made folder's place is left alone.
pub(super) fn remove_empty(dirs: &[PathBuf]) {
    for d in dirs {
        if std::fs::symlink_metadata(d).is_ok_and(|m| is_real_dir(&m)) {
            let _ = std::fs::remove_dir(d);
        }
    }
}

/// `m` is a folder's own, not a link's: no symlink, nor (on Windows) any
/// other reparse point, such as a junction.
fn is_real_dir(m: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    m.is_dir() && !m.file_type().is_symlink()
}

/// Make folder `dir` and any missing above it, top down, adding each this
/// call made itself to `made`, deepest first, as canonical paths (`dir`
/// may be relative, or name `..`): one that `create_dir` finds already
/// there (made meanwhile by someone else) is not this call's, and is never
/// put in `made`. On an error, `made` holds what was made so far.
pub(super) fn make_dirs(dir: &Path, made: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let missing: Vec<&Path> = dir
        .ancestors()
        .take_while(|p| {
            !p.as_os_str().is_empty()
                && matches!(std::fs::symlink_metadata(p),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        })
        .collect();
    for d in missing.into_iter().rev() {
        match std::fs::create_dir(d) {
            Ok(()) => {
                // Made again after a retry: owned once.
                let d = std::fs::canonicalize(d)?;
                if !made.contains(&d) {
                    made.insert(0, d);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    if std::fs::metadata(dir)?.is_dir() {
        Ok(())
    } else {
        Err(std::io::Error::other("not a folder"))
    }
}

/// Make folder `dir` as `make_dirs` says, then `make(canonical dir)`,
/// which makes a new file in it; returns both. If the folder goes missing
/// on the way (a refused paste took it away, empty, a moment ago), all of
/// it is done again, once.
pub(super) fn in_dir<T>(
    dir: &Path,
    made: &mut Vec<PathBuf>,
    make: impl Fn(&Path) -> std::io::Result<T>,
) -> std::io::Result<(PathBuf, T)> {
    let attempt = |made: &mut Vec<PathBuf>| -> std::io::Result<(PathBuf, T)> {
        make_dirs(dir, made)?;
        let dir = std::fs::canonicalize(dir)?;
        let t = make(&dir)?;
        Ok((dir, t))
    };
    match attempt(made) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => attempt(made),
        r => r,
    }
}
