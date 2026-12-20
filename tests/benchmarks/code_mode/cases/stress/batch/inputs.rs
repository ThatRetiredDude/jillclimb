//! Vary dispatch width, reply representation and consumption independently.

use serde::Serialize;

use crate::generator::data::GET;
use crate::generator::{Call, Catalogs, Cell, envelope, object, value};

const PAGES: usize = 22;
const ROWS_PER_PAGE: usize = 16;
const TEXT_PADDING: usize = 8_192;
const DELAY_PERIOD: usize = 3;

#[derive(Clone, Copy)]
enum Shape {
    Text,
    Structured,
    Both,
}

#[derive(Serialize)]
struct Page {
    rows: Vec<Row>,
}

impl Page {
    fn new(page: usize) -> Self {
        let padding = "x".repeat(TEXT_PADDING);
        let rows = (0..ROWS_PER_PAGE)
            .map(|i| Row {
                index: ROWS_PER_PAGE * page + i,
                text: format!("item \"{page}-{i}\"\n{padding}"),
            })
            .collect();
        Self { rows }
    }
}

#[derive(Serialize)]
struct Row {
    index: usize,
    text: String,
}

pub(super) fn inputs(_: &Catalogs) -> Vec<Cell> {
    let pages: Vec<_> = (0..PAGES).map(Page::new).collect();
    let mut cells = Vec::new();
    for width in [1, 5, PAGES] {
        let name = format!("batch-{PAGES}x{width}");
        cells.extend(batch(&name, &pages, Shape::Text, width));
    }
    for (label, shape) in [
        ("text", Shape::Text),
        ("structured", Shape::Structured),
        ("both", Shape::Both),
    ] {
        cells.extend(batch(&format!("envelope-{label}"), &pages[..1], shape, 1));
    }
    cells
}

fn batch(name: &str, pages: &[Page], shape: Shape, width: usize) -> [Cell; 2] {
    let mut ids = Vec::new();
    let mut calls = Vec::new();
    let mut checksum = 0;
    for (i, page) in pages.iter().enumerate() {
        let payload = value(page);
        let reply = match shape {
            Shape::Text => envelope(&payload, false),
            Shape::Both => envelope(&payload, true),
            Shape::Structured => object([
                ("content", value([(); 0])),
                ("structuredContent", payload),
                ("isError", value(false)),
            ]),
        };
        let id = format!("page-{i}");
        calls.push(Call::new(
            GET,
            object([("id", value(&id))]),
            reply,
            1 + i % DELAY_PERIOD,
        ));
        ids.push(id);
        for row in &page.rows {
            checksum += (i + 1) * (row.index + row.text.len());
        }
    }
    [("deliver", false), ("consume", true)].map(|(mode, consume)| {
        Cell::new(format!("{name}-{mode}"), calls.clone())
            .initial([
                ("ids", value(&ids)),
                ("width", value(width)),
                ("consume", value(consume)),
            ])
            .width(width)
            .expect_text(value([pages.len(), if consume { checksum } else { 0 }]).as_str())
    })
}
