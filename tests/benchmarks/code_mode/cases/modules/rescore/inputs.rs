use serde::Serialize;

use crate::generator::{Cell, value};

#[derive(Serialize)]
struct Entry {
    id: usize,
    rank: usize,
    tags: [String; 2],
}

#[derive(Serialize)]
struct ScoringRule {
    tag: String,
    weight: usize,
    boost: usize,
}

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let entries: Vec<_> = (0..72)
        .map(|id| Entry {
            id,
            rank: id % 23,
            tags: [19, 7].map(|n| format!("tag-{}", id % n)),
        })
        .collect();
    let entries = value(entries);
    [4, 17, 31, 57, 132]
        .map(|n| {
            let boosts: Vec<_> = (0..n)
                .map(|i| ScoringRule {
                    tag: format!("tag-{i}"),
                    weight: 1 + i % 8,
                    boost: i % 5,
                })
                .collect();
            Cell::new(format!("{family}-{n}"), [])
                .initial([("entries", entries.clone())])
                .var("boosts", value(boosts).as_str())
        })
        .into()
}
