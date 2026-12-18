//! Run a single coverage action. Bazel owns the graph and all intermediate
//! files. Neither libtest nor llvm-cov treats an empty selection as an error.
#![forbid(unsafe_code)]

use std::env;
use std::error::Error;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::Command;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [mode, program, args @ ..] = args.as_slice() else {
        return Err("expected an action and executable".into());
    };
    let mut command = Command::new(program);
    let counter = match mode.as_str() {
        "profile" => return profile(command, args),
        "lines" => Some("DA:"),
        "branches" => Some("BRDA:"),
        "html" | "check" => None,
        _ => return Err(format!("unknown coverage action {mode}").into()),
    };
    let (output, args) = args.split_first().ok_or("missing coverage output")?;
    command.args(args);
    if mode != "check" {
        // LLVM makes source arguments absolute. Map them back to the same
        // relative names in every sandbox, including the empty control map.
        let cwd = env::current_dir()?;
        command.arg(format!(
            "--path-equivalence=jillclimb/runtime,{}/jillclimb/runtime",
            cwd.display()
        ));
    }
    if mode == "html" {
        command.arg(format!("--output-dir={output}"));
    } else {
        command.stdout(File::create(output)?);
    }
    if !command.status()?.success() {
        return Err(format!("{program} failed").into());
    }
    if let Some(expected) = counter {
        // When no paths match LLVM can quietly export every linked file.
        let mut lines = BufReader::new(File::open(output)?).lines();
        let first = lines.next().ok_or("empty coverage map")??;
        if !first.starts_with("SF:jillclimb/runtime/") {
            return Err(format!("expected a runtime map in {output}, found {first}").into());
        }
        for line in lines {
            if line?.starts_with(expected) {
                return Ok(());
            }
        }
        return Err(format!("missing {mode} counters in {output}").into());
    }
    if mode == "html" && !Path::new(output).join("index.html").is_file() {
        return Err(format!("missing coverage index in {output}").into());
    }
    Ok(())
}

fn profile(mut command: Command, args: &[String]) -> Result<()> {
    let result = command.args(args).arg("--test-threads=1").output()?;
    let log = String::from_utf8(result.stdout)?;
    let passed = |line: &str| line.starts_with("test ") && line.ends_with(" ... ok");
    if !result.status.success() || !log.lines().any(passed) {
        std::io::stderr().write_all(&result.stderr)?;
        return Err(format!("no successful test run: {log}").into());
    }
    if let [mode, tests @ ..] = args
        && mode == "--exact"
    {
        for test in tests {
            let expected = format!("test {test} ... ok");
            if !log.lines().any(|line| line == expected) {
                return Err(format!("missing coverage test {test}").into());
            }
        }
    }
    Ok(())
}
