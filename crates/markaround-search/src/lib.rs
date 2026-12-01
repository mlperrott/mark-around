//! Finding things in a Folder, without any UI: the fuzzy matcher behind the
//! Quick Switcher and the Command Palette (PRD 4.2), and the Folder's file
//! index they search. Full-text Folder search will live here too.

pub mod fuzzy;
pub mod index;
