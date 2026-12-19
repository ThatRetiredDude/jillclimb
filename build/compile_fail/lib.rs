//! Paired, metadata-only type checks for trusted Rust client fixtures.
#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::Write;
use std::ops::Range;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::thread;

#[derive(Debug)]
enum Diagnostic<'a> {
    Code(&'a str),
    Message(&'a str),
}

struct Expectation<'a> {
    line: usize,
    span: Range<usize>,
    error: Diagnostic<'a>,
    count: usize,
}

impl<'a> Expectation<'a> {
    #[track_caller]
    fn parse(accepted: &str, rejected: &'a str) -> Self {
        let mut pass = accepted.lines();
        let mut fail = rejected.lines().enumerate();
        assert_eq!(pass.next(), Some("//@ check-pass"));
        assert_eq!(fail.next(), Some((0, "//@ check-fail")));
        let (start, end) = fail
            .next()
            .and_then(|(_, line)| line.strip_prefix("//@ diagnostic-span: "))
            .and_then(|range| range.split_once(".."))
            .expect("missing diagnostic columns");
        let span = start.parse::<usize>().unwrap()..end.parse::<usize>().unwrap();
        assert!(span.start > 0 && span.start < span.end);

        // Only the marked edit may differ from the control.
        let mut edit = None;
        let mut fail = fail.peekable();
        while let Some((index, after)) = fail.next() {
            let before = pass.next().expect("missing control line");
            for line in [before, after] {
                let line = line.trim_start();
                assert!(
                    !line.starts_with("//@") && !line.starts_with("//~"),
                    "unexpected directive {line}"
                );
            }
            if before == after {
                continue;
            }
            assert!(edit.is_none(), "multiple edited lines");
            // rustc columns count characters even when UTF-8 takes several bytes.
            let before = before.chars().collect::<Vec<_>>();
            let after = after.chars().collect::<Vec<_>>();
            let prefix = span.start - 1;
            let suffix = after
                .len()
                .checked_sub(span.end - 1)
                .expect("span past line end");
            assert!(before.len() >= prefix + suffix);
            assert_eq!(before[..prefix], after[..prefix]);
            assert_eq!(before[before.len() - suffix..], after[span.end - 1..]);

            let kind = fail
                .next()
                .and_then(|(_, line)| line.trim_start().strip_prefix("//~^ ERROR "))
                .filter(|kind| !kind.is_empty())
                .expect("missing error annotation on the edited line");
            let count = if fail
                .next_if(|(_, line)| line.trim_start().strip_prefix("//~| ERROR ") == Some(kind))
                .is_some()
            {
                2
            } else {
                1
            };
            let error = if kind.len() == 5
                && kind.starts_with('E')
                && kind.as_bytes()[1..].iter().all(u8::is_ascii_digit)
            {
                Diagnostic::Code(kind)
            } else {
                Diagnostic::Message(kind)
            };
            edit = Some((index + 1, error, count));
        }
        assert!(pass.next().is_none(), "extra control lines");
        let (line, error, count) = edit.expect("missing client edit");
        Self {
            line,
            span,
            error,
            count,
        }
    }
}

/// Compile both standalone clients and check the errors in the marked edit.
///
/// # Panics
/// Fails on missing or inconsistent directives, an invalid control, or a
/// diagnostic with the wrong kind, count or primary location.
#[track_caller]
pub fn check(accepted: &str, rejected: &str) {
    let Expectation {
        line,
        span,
        error,
        count,
    } = Expectation::parse(accepted, rejected);
    let config = fs::read_to_string(env::var_os("RUST_CLIENT_ARGS").unwrap()).unwrap();
    let mut rustc = compiler(&config);
    let dir = PathBuf::from(env::var_os("TEST_TMPDIR").unwrap());
    let metadata = dir.join(format!("{:?}.rmeta", thread::current().id()));
    rustc
        .args([
            "--edition=2024",
            "--forbid=unsafe_code",
            "--crate-name=jillclimb_typecheck_client",
            "--crate-type=lib",
            "--emit=metadata",
            "--error-format=short",
        ])
        .arg("-o")
        .arg(metadata)
        .arg("-");
    let valid = compile(&mut rustc, accepted);
    assert!(valid.status.success(), "invalid control: {valid:?}");

    let invalid = compile(&mut rustc, rejected);
    assert_eq!(invalid.status.code(), Some(1), "{invalid:?}");
    let diagnostics = String::from_utf8(invalid.stderr).unwrap();
    let location = format!("<anon>:{line}:");
    let expected = match error {
        Diagnostic::Code(code) => format!(": error[{code}]:"),
        Diagnostic::Message(text) => format!(": error: {text}"),
    };
    let mut sites = Vec::new();
    for msg in diagnostics.lines() {
        if let Some(msg) = msg.strip_prefix(&location)
            && let Some((column, rest)) = msg.split_once(&expected)
            && (matches!(error, Diagnostic::Code(_)) || rest.is_empty())
        {
            let column = column.parse().unwrap();
            assert!(
                span.contains(&column) && !sites.contains(&column),
                "{diagnostics}"
            );
            sites.push(column);
        }
    }
    let summary = format!("error: aborting due to {count} previous error");
    let exact = diagnostics.lines().any(|msg| msg.starts_with(&summary));
    assert!(
        sites.len() == count && exact,
        "expected {count} {error:?} on line {line} in {span:?}\n{rejected}\n{diagnostics}"
    );
}

// Metadata-only client compilations run inside a Bazel test, outside the
// ordinary Rustc actions. Check the resolved toolchain and the complete
// argument list before spawning either compiler process.
fn compiler(config: &str) -> Command {
    let mut lines = config.lines();
    let path = lines.next().expect("missing client compiler");
    let args = lines.clone();
    let root = lines.next().unwrap().strip_prefix("--sysroot=").unwrap();
    let name = root.strip_prefix("build/toolchains/jill_").unwrap();
    assert!(!name.contains('/') && name.ends_with("_rust_toolchain"));
    assert_eq!(path, format!("{root}/bin/rustc"));
    assert!(lines.next().unwrap().starts_with("--target="));
    for arg in lines {
        assert!(
            arg.starts_with("--extern=") || arg.starts_with("-Ldependency="),
            "unexpected client compiler argument {arg:?}"
        );
    }
    let mut command = Command::new(path);
    command.args(args);
    command
}

fn compile(rustc: &mut Command, source: &str) -> Output {
    let mut child = rustc
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}
