//! Paired, metadata-only type checks for trusted Rust client fixtures.
#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::thread;

/// Require a valid client, then one specific compiler error within a single-line edit.
///
/// # Panics
/// Fails the test if the edit is ambiguous, compilation fails unexpectedly,
/// or the diagnostic is missing, different or misplaced.
#[track_caller]
pub fn check(accepted: &str, from: &str, to: &str, code: &str) {
    let (prefix, suffix) = accepted.split_once(from).expect("missing edit");
    assert!(!from.is_empty() && accepted.rfind(from) == Some(prefix.len()));
    assert!(!from.contains('\n') && !to.contains('\n'));
    // compile inserts one crate attribute before the client.
    let line = 2 + prefix.bytes().filter(|b| *b == b'\n').count();
    let start = 1 + prefix.rsplit('\n').next().unwrap().chars().count();
    let span = start..start + to.chars().count();

    let config = fs::read_to_string(env::var_os("RUST_CLIENT_ARGS").unwrap()).unwrap();
    let mut rustc = compiler(&config);
    let dir = PathBuf::from(env::var_os("TEST_TMPDIR").unwrap());
    let metadata = dir.join(format!("{:?}.rmeta", thread::current().id()));
    rustc
        .args([
            "--edition=2024",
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

    let rejected = format!("{prefix}{to}{suffix}");
    let invalid = compile(&mut rustc, &rejected);
    assert_eq!(invalid.status.code(), Some(1), "{invalid:?}");
    let diagnostics = String::from_utf8(invalid.stderr).unwrap();
    let location = format!("<anon>:{line}:");
    let expected = format!(": error[{code}]:");
    let matched = diagnostics.lines().any(|msg| {
        let Some(msg) = msg.strip_prefix(&location) else {
            return false;
        };
        let Some((column, _)) = msg.split_once(&expected) else {
            return false;
        };
        column.parse().is_ok_and(|value| span.contains(&value))
    });
    let single = diagnostics
        .lines()
        .any(|msg| msg.starts_with("error: aborting due to 1 previous error"));
    assert!(
        matched && single,
        "expected {code} on line {line} in {span:?}\n{rejected}\n{diagnostics}"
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
    assert_eq!(lines.next(), Some("-Funsafe_code"));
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
    write!(
        child.stdin.take().unwrap(),
        "#![forbid(unsafe_code)]\n{source}"
    )
    .unwrap();
    child.wait_with_output().unwrap()
}
