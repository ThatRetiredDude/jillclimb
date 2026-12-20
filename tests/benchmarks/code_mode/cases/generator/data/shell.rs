//! Shell commands and replies are fixture data. No command runs on the host.

use std::fmt::Write as _;
use std::ops::Range;

use serde::Serialize;

use crate::generator::{Call, Json, object, value};

pub const EXEC: &str = "exec_command";
pub const PROJECT: &str = "/project";

/// Argument order varies across pinned sources. Preserve it as each recipe adds options.
pub struct Command {
    tool: &'static str,
    args: Vec<(&'static str, Json)>,
    ticks: usize,
    status: Status,
}

impl Command {
    fn new(tool: &'static str, args: Vec<(&'static str, Json)>) -> Self {
        Self {
            tool,
            args,
            ticks: 0,
            status: Status::ExitCode(0),
        }
    }

    pub fn workdir(mut self, directory: &str) -> Self {
        self.args.push(("workdir", value(directory)));
        self
    }

    pub fn max_output_tokens(mut self, tokens: usize) -> Self {
        self.args.push(("max_output_tokens", value(tokens)));
        self
    }

    pub fn yield_time_ms(mut self, ms: usize) -> Self {
        self.args.push(("yield_time_ms", value(ms)));
        self
    }

    pub fn exit_code(mut self, code: i32) -> Self {
        self.status = Status::ExitCode(code);
        self
    }

    pub fn session_id(mut self, id: usize) -> Self {
        self.status = Status::SessionId(id);
        self
    }

    fn delay(mut self, ticks: usize) -> Self {
        self.ticks = ticks;
        self
    }

    pub fn reply(self, output: impl AsRef<str>, tokens: usize) -> Call {
        let output = output.as_ref();
        let result = Reply {
            chunk_id: format!("c{:05}", output.chars().count() % 100_000),
            wall_time_seconds: 0.067,
            original_token_count: tokens,
            output,
            status: self.status,
        };
        Call::new(self.tool, object(self.args), value(result), self.ticks)
    }
}

#[derive(Serialize)]
struct Reply<'a> {
    chunk_id: String,
    wall_time_seconds: f64,
    original_token_count: usize,
    output: &'a str,
    #[serde(flatten)]
    status: Status,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    ExitCode(i32),
    SessionId(usize),
}

pub fn exec(cmd: impl AsRef<str>) -> Command {
    Command::new(EXEC, vec![("cmd", value(cmd.as_ref()))])
}

pub fn poll(session: usize) -> Command {
    Command::new(
        "write_stdin",
        vec![("session_id", value(session)), ("chars", value(""))],
    )
}

pub fn routes(lines: Range<usize>) -> String {
    const DIRS: [&str; 5] = ["index", "layout", "filter", "cache", "api"];
    const FILES: [&str; 3] = ["reader", "bridge", "view"];
    const MODES: [&str; 3] = ["local", "remote", "deferred"];
    let mut output = String::new();
    for i in lines {
        let dir = DIRS[i % DIRS.len()];
        let file = FILES[i % FILES.len()];
        let mode = MODES[i % MODES.len()];
        writeln!(
            output,
            r#"src/{dir}/{file}_{:02}.ts:{}: export const lane{i} = route("{mode}", {});"#,
            i % 17,
            5 * i + 1,
            i % 8
        )
        .unwrap();
    }
    output
}

pub fn log(lines: usize) -> String {
    const SUITES: [&str; 4] = ["layout", "sync", "cache", "api"];
    let mut output = String::new();
    for i in 0..lines {
        let (status, message) = if i % 39 == 7 {
            ("FAIL", " expected 7, got 3")
        } else {
            ("PASS", "")
        };
        let suite = SUITES[i % SUITES.len()];
        writeln!(
            output,
            "{status} {i:03} test/{suite}_{}.spec.ts ({} ms){message}",
            i % 20,
            5 + 11 * i % 89
        )
        .unwrap();
    }
    output
}

pub fn commands(n: usize) -> Vec<Call> {
    (0..n)
        .map(|i| {
            let start = 8 * i;
            let count = 8 + i;
            exec(format!(r#"rg -n "lane{i}" src/lane{i}.ts"#))
                .workdir(PROJECT)
                .max_output_tokens(2500)
                .delay(i % 4)
                .reply(routes(start..start + count), 22 * count)
        })
        .collect()
}
