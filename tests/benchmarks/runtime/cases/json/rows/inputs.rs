//! Compare strings, objects and arrays while varying one feature of the rows.

use anyhow::Result;
use serde::Serialize;

use crate::generator::{Json, value};

const COUNT: usize = 5_000;
const GROUPS: usize = 32;
const SCORES: usize = 1_000;
const MATCHED_BYTES: usize = 415_850;

#[derive(Serialize)]
struct Rows<T> {
    rows: T,
}

#[derive(Serialize)]
struct Row {
    active: bool,
    group: String,
    id: usize,
    name: String,
    score: usize,
    tag: &'static str,
}

impl Row {
    fn new(id: usize, prefix: &str, name_id: usize) -> Self {
        Self {
            active: id.is_multiple_of(2),
            group: format!("g{:02}", id % GROUPS),
            id,
            name: format!("{prefix}-{name_id:05}"),
            score: id % SCORES,
            tag: "ok",
        }
    }

    fn into_tuple(self) -> impl Serialize {
        (
            self.active,
            self.group,
            self.id,
            self.name,
            self.score,
            self.tag,
        )
    }
}

#[derive(Serialize)]
struct Slim {
    id: usize,
    name: String,
}

pub(super) fn inputs(publish: &mut impl FnMut(&str, Json) -> Result<()>) -> Result<()> {
    for count in [0, 100, 1_000, 2_500, COUNT, 10_000] {
        publish(
            &format!("rows-{count}"),
            rows(count, |i| Row::new(i, "item", i)),
        )?;
    }
    let padding = MATCHED_BYTES - r#"{"rows":""}"#.len();
    publish(
        &format!("string-{MATCHED_BYTES}"),
        value(Rows {
            rows: "x".repeat(padding),
        }),
    )?;
    for (shape, prefix) in [("escaped", "\n\t\\\""), ("utf8", "東京")] {
        publish(
            &format!("{shape}-{COUNT}"),
            rows(COUNT, |i| Row::new(i, prefix, i)),
        )?;
    }
    publish(
        &format!("same-name-{COUNT}"),
        rows(COUNT, |i| Row::new(i, "item", 0)),
    )?;
    publish(
        &format!("tuple-{COUNT}"),
        rows(COUNT, |i| Row::new(i, "item", i).into_tuple()),
    )?;

    // Distribute padding evenly so these two-field rows match rows-5000 in bytes.
    let empty = rows(COUNT, |id| Slim {
        id,
        name: String::new(),
    });
    let padding = MATCHED_BYTES - empty.as_str().len();
    publish(
        &format!("slim-{COUNT}"),
        rows(COUNT, |id| Slim {
            id,
            name: "x".repeat(padding / COUNT + usize::from(id < padding % COUNT)),
        }),
    )
}

fn rows<T>(count: usize, make: impl FnMut(usize) -> T) -> Json
where
    T: Serialize,
{
    value(Rows {
        rows: (0..count).map(make).collect::<Vec<_>>(),
    })
}
