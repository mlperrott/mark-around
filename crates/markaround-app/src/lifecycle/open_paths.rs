//! Which Document is open at which path, so that none is opened twice.

use super::*;
use std::collections::HashMap;

/// Which Editor has each file open, app-wide: a file is open at most once,
/// so two Editors never write the same file or share its journal.
#[derive(Default)]
struct OpenPaths(HashMap<PathBuf, EntityId>);

impl Global for OpenPaths {}

/// The Editor that has `path` open, if any.
pub(crate) fn editor_for(path: &Path, cx: &App) -> Option<EntityId> {
    cx.try_global::<OpenPaths>()?
        .0
        .get(&canonical_path(path))
        .copied()
}

/// The key Editor `id` is registered under: the canonical path its file
/// had when opened or last saved. It is what Agents are told, so it names
/// the Document even once a link it was opened through no longer resolves.
pub(crate) fn open_key(id: EntityId, cx: &App) -> Option<PathBuf> {
    cx.try_global::<OpenPaths>()?
        .0
        .iter()
        .find(|(_, v)| **v == id)
        .map(|(k, _)| k.clone())
}

/// The Editor registered under exactly `key` (`open_key`).
pub(crate) fn editor_at_key(key: &Path, cx: &App) -> Option<EntityId> {
    cx.try_global::<OpenPaths>()?.0.get(key).copied()
}

/// Editor `id` is gone: its path is free to open again.
pub(super) fn release(id: EntityId, cx: &mut App) {
    if cx.try_global::<OpenPaths>().is_some() {
        cx.global_mut::<OpenPaths>().0.retain(|_, v| *v != id);
    }
}

impl Editor {
    /// Record this Editor as the one with its file open, under the key its
    /// journal has, dropping any key it had before (a save may move it:
    /// Save As, or a link retargeted since it was opened).
    pub(crate) fn claim_path(&mut self, cx: &mut Context<Self>) {
        let id = cx.entity_id();
        let open = &mut cx.default_global::<OpenPaths>().0;
        open.retain(|_, v| *v != id);
        if let Some(p) = &self.path {
            open.insert(canonical_path(p), id);
        }
    }

    /// Why saving to `path` must not happen: another Editor has that file
    /// open, so the two would write one file and share its journal.
    pub(crate) fn open_elsewhere(&self, path: &Path, cx: &Context<Self>) -> Option<String> {
        let other = editor_for(path, cx).is_some_and(|id| id != cx.entity_id());
        other.then(|| {
            format!(
                "Not saved: {} is open in another tab. Close it first.",
                path.display()
            )
        })
    }
}
