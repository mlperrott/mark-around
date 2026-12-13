//! Finding things in a Folder, without any UI: the fuzzy matcher behind the
//! Quick Switcher and the Command Palette (PRD 4.2), the Folder's file
//! index they search, full-text search across its Markdown files, and
//! finding every match in one Document's text (`find`).

pub mod find;
pub mod fulltext;
pub mod fuzzy;
pub mod index;
