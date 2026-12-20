use std::fmt::Write as _;

use crate::generator::Cell;
use crate::generator::data::{PROJECT, exec};

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    [("short", 8), ("long", 48), ("tail", 134)]
        .map(|(size, count)| {
            let (script, output) = script(count);
            let call = exec(script)
                .workdir(PROJECT)
                .max_output_tokens(4800)
                .reply(output, count * 9);
            Cell::new(format!("{family}-{size}"), [call])
        })
        .into()
}

fn script(count: usize) -> (String, String) {
    let mut cmd = String::from(
        r#"python - <<'PY'
from pathlib import Path
root=Path("src")
paths=[
"#,
    );
    let mut output = String::new();
    for i in 0..count {
        let number = i % 39;
        writeln!(cmd, r#"    ("module_{i:03}.ts", "lane_{i:03}", {number}),"#).unwrap();
        writeln!(output, "module_{i:03}.ts {} {number}", i % 3).unwrap();
    }
    cmd.push_str(
        "]
for name, key, number in paths:
    data=(root / name).read_text().splitlines()
    print(name, sum(key in line for line in data), number)
PY",
    );
    (cmd, output)
}
