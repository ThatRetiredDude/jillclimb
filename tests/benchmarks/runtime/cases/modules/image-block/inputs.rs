use crate::generator::{Call, Cell, array, object, value};

const TILE: &str = concat!(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAA",
    "C0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
);

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    let args = object([("path", value("/project/tile.png"))]);
    let image = object([
        ("type", value("image")),
        ("mimeType", value("image/png")),
        ("data", value(TILE)),
    ]);
    let result = object([("content", array([image]))]);
    let call = Call::new("view_image", args, result, 0);
    vec![Cell::new(family, [call])]
}
