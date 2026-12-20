//! Records returned by the synthetic note library.

use std::ops::Range;

use serde::Serialize;

use crate::generator::{Call, envelope, object, value};

pub const GET: &str = "mcp__library__get_note";
pub const SEARCH: &str = "mcp__library__search";
const TITLES: [&str; 8] = [
    "Garden layout",
    "Café inventory",
    "Overnight timetable",
    "Résumé review",
    "Festival lighting",
    "Plan 🦆",
    "Field notes 東京",
    "Archive index",
];
const QUARTERS: [&str; 4] = ["Q1", "Q2", "Q3", "Q4"];
const TAGS: [&str; 3] = ["blue", "amber", "green"];

#[derive(Serialize)]
pub struct Note {
    pub id: String,
    title: String,
    owner: String,
    pub rank: usize,
    active: bool,
    tags: [&'static str; 2],
    summary: String,
}

pub fn note_id(i: usize) -> String {
    format!("note-{i:04}")
}

pub fn note(i: usize) -> Note {
    Note {
        id: note_id(i),
        title: format!("{} / {i}", TITLES[i % TITLES.len()]),
        owner: format!("desk-{:02}", i % 9),
        rank: (86 + 31 * i) % 113,
        active: i % 5 != 2,
        tags: [TAGS[i % TAGS.len()], QUARTERS[i % QUARTERS.len()]],
        summary: format!(
            "Review batch {i} before the next pickup. Bin {}, shelf {}.",
            i % 41,
            i % 13
        ),
    }
}

pub fn notes(range: Range<usize>) -> Vec<Note> {
    range.map(note).collect()
}

pub fn get_note(note: &Note, ticks: usize) -> Call {
    let args = object([("id", value(&note.id))]);
    Call::new(GET, args, envelope(&value(note), true), ticks)
}

pub fn requests(n: usize) -> Vec<Call> {
    (0..n).map(|i| get_note(&note(i), 3 - i % 4)).collect()
}

pub fn text_search(query: &str, range: Range<usize>) -> Call {
    let args = object([("query", value(query)), ("limit", value(range.len()))]);
    let hits = object([("hits", value(notes(range)))]);
    Call::new(SEARCH, args, envelope(&hits, false), 0)
}

pub fn lookups(n: usize) -> Vec<Call> {
    const LIMIT: usize = 12;
    (0..n)
        .map(|i| {
            let args = object([
                ("query", value(format!("zone {i}"))),
                ("limit", value(LIMIT)),
                ("sort", value("fresh")),
                ("cursor", value(None::<&str>)),
            ]);
            let start = 6 * i;
            let result = object([("hits", value(notes(start..start + LIMIT)))]);
            Call::new(SEARCH, args, envelope(&result, true), i % 3)
        })
        .collect()
}
