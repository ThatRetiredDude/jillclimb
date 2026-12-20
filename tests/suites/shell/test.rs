//! Exercise the public shell and its process exit status.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use jillclimb::Resource;

fn run(args: &[&str], input: &str) -> Output {
    let mut child = Command::new(std::env::var_os("JILLCLIMB").expect("shell runfile"))
        .args(args)
        .env(
            "BUILD_WORKING_DIRECTORY",
            std::env::var_os("TEST_TMPDIR").unwrap(),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn succeeds(args: &[&str], input: &str, expected: &str) {
    let output = run(args, input);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, expected.as_bytes());
    assert!(output.stderr.is_empty(), "{output:?}");
}

fn fails(args: &[&str], input: &str, cause: &str) {
    let output = run(args, input);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(cause),
        "{output:?}"
    );
    assert!(output.stdout.is_empty(), "{output:?}");
}

/// All batch modes run a whole script and print its completion.
#[test]
fn input_modes() {
    let source = include_str!("cases/input_modes.js");
    let path = PathBuf::from(std::env::var_os("TEST_TMPDIR").unwrap()).join("input.js");
    std::fs::write(path, source).unwrap();
    succeeds(&["input.js"], "", "42\n");
    fails(&["--source-bytes", "0", "input.js"], "", "--source-bytes");
    succeeds(&["--eval", source], "", "42\n");
    succeeds(&["-e", include_str!("cases/negative_one.js")], "", "-1\n");
    succeeds(&["-"], source, "42\n");
    succeeds(&[], source, "42\n");
    fails(
        &["input.js", "-e", include_str!("cases/one.raw.js")],
        "",
        "cannot be used",
    );
    fails(&["missing.js"], "", "cannot open");
}

/// Lines share state across guest exceptions and syntax errors.
#[test]
fn repl() {
    let output = run(&["--repl"], include_str!("cases/repl.raw.js"));
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"42\n");
    let errors = String::from_utf8(output.stderr).unwrap();
    assert!(errors.contains("exception"), "{errors}");
    assert!(errors.contains("syntax error"), "{errors}");
}

/// A later REPL turn can handle a rejection from an earlier script.
#[test]
fn repl_rejection() {
    let output = run(&["--repl"], include_str!("cases/repl_rejection.raw.js"));
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"42\n");
    assert_eq!(output.stderr, b"unhandled promise rejection\n");
}

/// Guest output, promise jobs and module completion precede process exit.
#[test]
fn jobs() {
    succeeds(
        &["-q", "-e", include_str!("cases/jobs.js")],
        "",
        "a true 3n\n42\n",
    );
    succeeds(
        &["--module", "-e", include_str!("cases/jobs_2.js")],
        "",
        "42\n",
    );
    fails(
        &["--module", "-e", include_str!("cases/jobs_3.js")],
        "",
        "pending",
    );
    fails(
        &["-e", include_str!("cases/jobs_4.js")],
        "",
        "unhandled promise rejection",
    );
    fails(&["-e", include_str!("cases/jobs_5.js")], "", "TypeError");
}

/// Resource policy controls work without implicitly granting string compilation.
#[test]
fn grants() {
    fails(&["-e", include_str!("cases/grants.js")], "", "capability");
    succeeds(
        &[
            "--allow-eval",
            "--bounded",
            "-e",
            include_str!("cases/grants.js"),
        ],
        "",
        "42\n",
    );
}

/// Both presets accept per-resource overrides, including zero and unlimited.
#[test]
fn quotas() {
    let mut args = vec!["--bounded".to_owned()];
    for resource in Resource::ALL {
        args.push(format!("--{}", resource.name().replace('_', "-")));
        args.push("unlimited".to_owned());
    }
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    succeeds(&args, include_str!("cases/one.raw.js"), "1\n");
    fails(
        &["--fuel", "0", "-e", include_str!("cases/one.raw.js")],
        "",
        "Fuel",
    );
    fails(
        &[
            "--memory-bytes",
            "0",
            "-e",
            include_str!("cases/one.raw.js"),
        ],
        "",
        "MemoryBytes",
    );
    fails(
        &["--parse-work", "0"],
        include_str!("cases/one.raw.js"),
        "ParseWork",
    );
    fails(&["--fuel", "unknown"], "", "nonnegative integer");
}

/// Source limits are inclusive in bytes and oversized input never executes a prefix.
#[test]
fn source_limits() {
    succeeds(&["--source-bytes", "0"], "", "");
    succeeds(
        &["--source-bytes", "4"],
        include_str!("cases/source_limits.raw.js"),
        "é\n",
    );
    succeeds(
        &["--repl", "--source-bytes", "4"],
        &format!(include_str!("cases/source_limits_2.js.in"), cr = '\r'),
        "é\né\n",
    );
    fails(
        &[
            "--source-bytes",
            "3",
            "-e",
            include_str!("cases/source_limits.raw.js"),
        ],
        "",
        "--source-bytes",
    );
    fails(
        &["--source-bytes", "3"],
        include_str!("cases/source_limits.raw.js"),
        "--source-bytes",
    );
    fails(
        &["--source-bytes", "8"],
        include_str!("cases/source_limits_3.raw.js"),
        "--source-bytes",
    );
    let source = format!(
        include_str!("cases/source_limits.js.in"),
        " ".repeat(1 << 20)
    );
    succeeds(&[], &source, "42\n");
}

/// The host checks each generated buffer even when the outer script fits.
#[test]
fn compilation_buffers() {
    let eval = include_str!("cases/compilation_buffers.raw.js");
    fails(
        &["--allow-eval", "--source-bytes", "129"],
        eval,
        "--source-bytes",
    );
    succeeds(&["--allow-eval", "--source-bytes", "130"], eval, "42\n");
    fails(
        &["--bytecode-bytes", "0"],
        include_str!("cases/one.raw.js"),
        "--bytecode-bytes",
    );
    fails(
        &["--allow-eval", "--bytecode-bytes", "16384"],
        include_str!("cases/compilation_buffers_2.raw.js"),
        "--bytecode-bytes",
    );
    for limit in ["unlimited", &usize::MAX.to_string()] {
        succeeds(
            &["--source-bytes", limit, "--bytecode-bytes", limit],
            include_str!("cases/one.raw.js"),
            "1\n",
        );
    }
}

/// Both compilation and uncaught error output retain their safe causes.
/// An own accessor is opaque and the next line still runs.
#[test]
fn diagnostics() {
    let output = run(&["--repl"], include_str!("cases/diagnostics.raw.js"));
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"42\n");
    let errors = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        errors.lines().collect::<Vec<_>>(),
        [
            "JavaScript syntax error at byte 9: invalid string escape",
            "JavaScript syntax error at byte 9: unterminated string or template",
            "uncaught SyntaxError: invalid atom character",
            "uncaught SyntaxError: invalid quantifier",
            "uncaught Error",
            r"uncaught Error: line\nbreak",
        ]
    );
}
