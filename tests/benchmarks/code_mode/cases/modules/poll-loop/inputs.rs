use crate::generator::Cell;
use crate::generator::data::{BATCH_SIZES, exec, log, poll};

const SESSION: usize = 77;
const TOKENS: [usize; 9] = [53, 66, 80, 93, 114, 127, 141, 154, 167];

pub(super) fn inputs(family: &str) -> Vec<Cell> {
    BATCH_SIZES
        .map(|n| {
            let start = exec("npm run check")
                .yield_time_ms(300)
                .session_id(SESSION)
                .reply("queued\n", 2);
            let mut calls = vec![start];
            for (i, &tokens) in TOKENS[..n - 1].iter().enumerate() {
                let mut step = poll(SESSION).yield_time_ms(1000);
                if i + 2 < n {
                    step = step.session_id(SESSION);
                }
                calls.push(step.reply(log(4 + i), tokens));
            }
            Cell::new(format!("{family}-{n}"), calls).width(1)
        })
        .into()
}
