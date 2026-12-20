//! Keep the raw and escaped byte counts constant as the file count varies.

use crate::generator::data::Empty;
use crate::generator::{Call, Catalogs, Cell, value};

const PATCH_BYTES: usize = 4_096;
const BODY_LINES: usize = 12;

pub(super) fn inputs(_: &Catalogs) -> Vec<Cell> {
    [1, 2, 6]
        .into_iter()
        .map(|files| {
            let patch = value(patch(files));
            let result = value(Empty {});
            let call = Call::new("apply_patch", patch.clone(), result, 1);
            Cell::new(format!("patch-files-{files}"), [call])
                .initial([("patch", patch)])
                .expect_text("{}")
        })
        .collect()
}

fn patch(files: usize) -> String {
    let mut lines = vec![String::from("*** Begin Patch")];
    for i in 0..files {
        lines.push(format!("*** Add File: part-{i}.txt"));
        lines.extend(std::iter::repeat_n(
            String::from("+"),
            BODY_LINES / files - 1,
        ));
    }
    lines.push(String::from("*** End Patch"));
    let padding = PATCH_BYTES - lines.iter().map(|s| s.len() + 1).sum::<usize>();
    let additions = BODY_LINES - files;
    for (i, line) in lines
        .iter_mut()
        .filter(|line| line.starts_with('+'))
        .enumerate()
    {
        line.push_str(&"x".repeat(padding / additions + usize::from(i < padding % additions)));
    }
    lines.push(String::new());
    lines.join("\n")
}
