//! Run with `--config=benchmark`, `BENCH_CASE` and `--runs_per_test` as for
//! `JetStream`. The v8 target uses the same verified fixtures and mock.
//! Only the jillclimb target supports `--config=callgrind[-cache]`.
#![forbid(unsafe_code)]
#![cfg(test)]

mod v8_command;

use std::env;
use std::error::Error;
use std::path::Path;
use std::process::Command;

use jillclimb_benchmarks::{Suite, Timing};
use jillclimb_cases::Case;

/// Each selected fixture must complete and validate in a fresh worker.
#[test]
fn runtime() {
    let oracle = env::var_os("V8_SCRIPT").is_some();
    let label = if oracle {
        "runtime-v8-no-lazy"
    } else {
        "runtime"
    };
    let cases = Case::all();
    let mut suite = Suite::new(label, cases.len());
    for case in cases {
        suite.run_fixture(
            case.name,
            case.source_bytes,
            &case.detail(),
            |path, profile, timing| {
                let input = case.read(path)?;
                if let Some(profiler) = profile {
                    assert!(!oracle);
                    return profiler
                        .runtime(label, case.name, &input, case.is_json())
                        .map(Some)
                        .map_err(|e| e.to_string());
                }
                drop(input);
                sample(path, case.is_json(), oracle, timing).map_err(|e| e.to_string())
            },
        );
    }
    suite.finish();
    // An interrupted or failed invocation must not be scored, even if the
    // last visible PASS row is the last selected case in its shard.
    let directory = env::var_os("TEST_UNDECLARED_OUTPUTS_DIR").unwrap();
    let selection = env::var("BENCH_CASE").unwrap_or_else(|_| "*".into());
    std::fs::write(Path::new(&directory).join("selection.txt"), selection).unwrap();
}

fn sample(
    path: &Path,
    json: bool,
    oracle: bool,
    timing: &mut Timing,
) -> Result<Option<(usize, usize)>, Box<dyn Error>> {
    let mut cmd = if oracle {
        v8_command::worker()?
    } else {
        Command::new(env::var("RUNTIME_SAMPLE")?)
    };
    let result = cmd
        .arg(if json { "json" } else { "module" })
        .arg(path)
        .output()?;
    if !result.status.success() {
        return Err(format!(
            "worker {} {}",
            result.status,
            String::from_utf8_lossy(&result.stderr)
        )
        .into());
    }
    let fields: Vec<_> = std::str::from_utf8(&result.stdout)?
        .split_ascii_whitespace()
        .collect();
    let [compile, execute, counters @ ..] = fields.as_slice() else {
        return Err("missing worker result".into());
    };
    let usage = match (oracle, counters) {
        (true, []) => None,
        (false, [fuel, live]) => Some((fuel.parse()?, live.parse()?)),
        _ => return Err("invalid resource counters".into()),
    };
    timing.compile_ns = match (json, *compile) {
        (true, "-") => None,
        (false, ns) => Some(ns.parse()?),
        _ => return Err("unexpected compile phase".into()),
    };
    timing.execute_ns = Some(execute.parse()?);
    if timing.compile_ns == Some(0) || timing.execute_ns == Some(0) {
        return Err("empty timing".into());
    }
    Ok(usage)
}
