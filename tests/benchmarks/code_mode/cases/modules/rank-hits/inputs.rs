use crate::generator::data::{SEARCH, notes};
use crate::generator::{Call, Cell, envelope, object, value};

const LIMIT: usize = 50;

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    [1, 4, 9, 16, 36, 75, 109]
        .map(|n| {
            let terms: Vec<_> = (0..n)
                .map(|i| format!(r#"tag:sector-{i} AND label:"group {}""#, i % 17))
                .collect();
            let args = object([
                ("query", value(terms.join(" OR "))),
                ("limit", value(LIMIT)),
                (
                    "fields",
                    value(["title", "active", "tags", "rank", "owner", "id"]),
                ),
            ]);
            let page = object([("hits", value(notes(n..n + LIMIT)))]);
            let call = Call::new(SEARCH, args, envelope(&page, n % 2 == 1), 0);
            Cell::new(format!("{family}-{n}"), [call])
        })
        .into()
}
