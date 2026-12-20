use std::fmt::Write as _;

use crate::generator::data::Empty;
use crate::generator::{Call, Cell, value};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    [
        ("minimal", 3),
        ("regular", 31),
        ("long", 137),
        ("tail", 311),
    ]
    .map(|(size, count)| {
        let call = Call::new("apply_patch", value(palette(count)), value(Empty {}), 0);
        Cell::new(format!("{family}-{size}"), [call])
    })
    .into()
}

fn palette(count: usize) -> String {
    let mut patch =
        String::from("*** Begin Patch\n*** Add File: src/palette.ts\n+export const palette = [\n");
    for i in 0..count {
        let rgb = value([3, 7, 19].map(|k| i * k % 256));
        writeln!(patch, r#"+  {{ name: "shade{i:03}", rgb: {rgb} }},"#).unwrap();
    }
    patch.push_str("+] as const;\n*** End Patch\n");
    patch
}
