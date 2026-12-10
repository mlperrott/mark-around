//! Building a grammar gives its huge scratch table back to the OS: SQL's
//! query analysis asks for 16.2 MiB and frees it, and none of it stays
//! mapped (on macOS, malloc kept it dirty for the life of the app). In its
//! own test binary, so no other test holds a huge block meanwhile: keep it
//! the only test here, as the counts are the whole process's. Unix only,
//! as only there are huge blocks mapped on their own.

#![cfg(unix)]

use markaround_highlight::{highlight, huge_blocks, Lang};

#[test]
fn building_sql_gives_its_scratch_table_back() {
    assert_eq!(huge_blocks(), (0, 0), "no grammar built yet");
    let hl = highlight(Lang::Sql, "SELECT id FROM users WHERE id = 1;");
    assert!(!hl.is_empty(), "SQL is highlighted");
    let (made, mapped) = huge_blocks();
    assert!(made > 0, "the scratch table was mapped on its own");
    assert_eq!(mapped, 0, "and unmapped once freed");
}
