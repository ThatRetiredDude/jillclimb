//! Exercise the public shell and its process exit status.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use jillclimb_interpreter::Resource;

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
    let source = "let n = 6;\nn * 7";
    let path = PathBuf::from(std::env::var_os("TEST_TMPDIR").unwrap()).join("input.js");
    std::fs::write(path, source).unwrap();
    succeeds(&["input.js"], "", "42\n");
    fails(&["--source-bytes", "0", "input.js"], "", "--source-bytes");
    succeeds(&["--eval", source], "", "42\n");
    succeeds(&["-e", "-1"], "", "-1\n");
    succeeds(&["-"], source, "42\n");
    succeeds(&[], source, "42\n");
    fails(&["input.js", "-e", "1"], "", "cannot be used");
    fails(&["missing.js"], "", "cannot open");
}

/// Lines share state across guest exceptions and syntax errors.
#[test]
fn repl() {
    let output = run(
        &["--repl"],
        "let n = 6;\nthrow 1;\nlet = ;\nn * 7\n.exit\nprint(0)\n",
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"42\n");
    let errors = String::from_utf8(output.stderr).unwrap();
    assert!(errors.contains("exception"), "{errors}");
    assert!(errors.contains("syntax error"), "{errors}");
}

/// A later REPL turn can handle a rejection from an earlier script.
#[test]
fn repl_rejection() {
    let output = run(
        &["--repl"],
        "let p = Promise.reject(42);\np.catch(n => print(n)); undefined\n",
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"42\n");
    assert_eq!(output.stderr, b"unhandled promise rejection\n");
}

/// Guest output, promise jobs and module completion precede process exit.
#[test]
fn jobs() {
    succeeds(
        &[
            "-q",
            "-e",
            "print('a', true, 3n); Promise.resolve(42).then(n => console.log(n))",
        ],
        "",
        "a true 3n\n42\n",
    );
    succeeds(
        &["--module", "-e", "print(await Promise.resolve(42))"],
        "",
        "42\n",
    );
    fails(
        &["--module", "-e", "await new Promise(() => {})"],
        "",
        "pending",
    );
    fails(
        &["-e", "Promise.reject(1); 42"],
        "",
        "unhandled promise rejection",
    );
    fails(&["-e", "throw new TypeError()"], "", "TypeError");
}

/// Resource policy controls work without implicitly granting string compilation.
#[test]
fn grants() {
    fails(&["-e", "eval('42')"], "", "capability");
    succeeds(
        &["--allow-eval", "--bounded", "-e", "eval('42')"],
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
    succeeds(&args, "1", "1\n");
    fails(&["--fuel", "0", "-e", "1"], "", "Fuel");
    fails(&["--memory-bytes", "0", "-e", "1"], "", "MemoryBytes");
    fails(&["--parse-work", "0"], "1", "ParseWork");
    fails(&["--fuel", "unknown"], "", "nonnegative integer");
}

/// Source limits are inclusive in bytes and oversized input never executes a prefix.
#[test]
fn source_limits() {
    succeeds(&["--source-bytes", "0"], "", "");
    succeeds(&["--source-bytes", "4"], "'é'", "é\n");
    succeeds(&["--repl", "--source-bytes", "4"], "'é'\r\n'é'\n", "é\né\n");
    fails(&["--source-bytes", "3", "-e", "'é'"], "", "--source-bytes");
    fails(&["--source-bytes", "3"], "'é'", "--source-bytes");
    fails(
        &["--source-bytes", "8"],
        "print(1);print(2)",
        "--source-bytes",
    );
    let source = format!("{}42", " ".repeat(1 << 20));
    succeeds(&[], &source, "42\n");
}

/// The host checks each generated buffer even when the outer script fits.
#[test]
fn compilation_buffers() {
    let eval = "eval(' '.repeat(128) + '42')";
    fails(
        &["--allow-eval", "--source-bytes", "129"],
        eval,
        "--source-bytes",
    );
    succeeds(&["--allow-eval", "--source-bytes", "130"], eval, "42\n");
    fails(&["--bytecode-bytes", "0"], "1", "--bytecode-bytes");
    fails(
        &["--allow-eval", "--bytecode-bytes", "16384"],
        "eval(' '.repeat(16384) + '42')",
        "--bytecode-bytes",
    );
    for limit in ["unlimited", &usize::MAX.to_string()] {
        succeeds(
            &["--source-bytes", limit, "--bytecode-bytes", limit],
            "1",
            "1\n",
        );
    }
}
