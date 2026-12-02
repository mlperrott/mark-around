//! Finding things in a Folder, without any UI: the fuzzy matcher behind the
//! Quick Switcher and the Command Palette (PRD 4.2), the Folder's file
//! index they search, and full-text search across its Markdown files.

pub mod fulltext;
pub mod fuzzy;
pub mod index;
