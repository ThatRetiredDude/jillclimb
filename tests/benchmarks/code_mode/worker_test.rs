//! Supply modified fixtures directly so that a pin mismatch cannot mask a
//! broken result check in either worker.
#![forbid(unsafe_code)]
#![cfg(test)]

mod v8_command;

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::thread;

use serde_json::Value;

struct Fixture {
    source: String,
    output: String,
    trace: String,
    plan: Value,
    buffers: Vec<String>,
}

impl Fixture {
    fn read(name: &str) -> Self {
        let file = fs::read_to_string(input(name)).unwrap();
        let mut fields = file.split('\0').map(str::to_owned);
        Self {
            source: fields.next().unwrap(),
            output: fields.next().unwrap(),
            trace: fields.next().unwrap(),
            plan: serde_json::from_str(&fields.next().unwrap()).unwrap(),
            buffers: fields.collect(),
        }
    }

    fn source(mut self, text: &str) -> Self {
        self.source = text.into();
        self
    }

    fn replace(mut self, before: &str, after: &str) -> Self {
        assert!(
            self.source.contains(before),
            "missing mutation site {before}"
        );
        self.source = self.source.replace(before, after);
        self
    }

    fn check(self, expect: Verdict) {
        let mut fields = vec![self.source, self.output, self.trace, self.plan.to_string()];
        fields.extend(self.buffers);
        check("module", fields.join("\0").as_bytes(), expect);
    }
}

#[derive(Clone, Copy)]
enum Verdict {
    Sample,
    Failure,
    ErrorContaining(&'static str),
}

fn input(name: &str) -> PathBuf {
    PathBuf::from(env::var_os("INPUTS").unwrap()).join(name)
}

fn check(kind: &str, bytes: &[u8], expect: Verdict) {
    let file =
        PathBuf::from(env::var_os("TEST_TMPDIR").unwrap()).join(thread::current().name().unwrap());
    fs::write(&file, bytes).unwrap();
    let native = Command::new(env::var_os("CODE_MODE_SAMPLE").unwrap());
    for mut worker in [native, v8_command::worker().unwrap()] {
        let output = worker.arg(kind).arg(&file).output().unwrap();
        let valid = matches!(expect, Verdict::Sample);
        assert_eq!(output.status.success(), valid, "{worker:?} {output:?}");
        // Node can print a timing before it exits for an unhandled rejection.
        // The runner accepts output only from a successful exit.
        if valid {
            assert!(
                !output.stdout.trim_ascii().is_empty(),
                "{worker:?} {output:?}"
            );
        }
        if let Verdict::ErrorContaining(reason) = expect {
            assert!(
                String::from_utf8_lossy(&output.stderr).contains(reason),
                "{worker:?} {output:?}"
            );
        }
    }
}

/// Neither lossy decoding nor dropping a duplicate member is a valid round trip.
#[test]
fn json() {
    for bad in [
        b"\"\x80\"".as_slice(),
        b"{",
        br#"{"blocks":{"x":"a","x":"b"}}"#,
    ] {
        check("json", bad, Verdict::Failure);
    }
}

/// A V8 sample would charge static compilation to execution without --no-lazy.
#[test]
fn lazy_compilation() {
    let output = Command::new(env::var_os("NODE").unwrap())
        .env_remove("NODE_OPTIONS")
        .args(["--jitless", "--experimental-vm-modules"])
        .arg(env::var_os("V8_SCRIPT").unwrap())
        .arg("module")
        .arg(input("status"))
        .output()
        .unwrap();
    assert!(!output.status.success() && output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--no-lazy"));
}

/// Failed and pending evaluations cannot pass. Detached ready jobs
/// must run before the host observes a successful evaluation.
#[test]
fn completion() {
    for source in [
        include_str!("worker_cases/syntax-error.raw.js"),
        include_str!("worker_cases/throw.js"),
        include_str!("worker_cases/pending.js"),
        include_str!("worker_cases/unhandled.js"),
    ] {
        Fixture::read("empty")
            .source(source)
            .check(Verdict::Failure);
    }
    Fixture::read("emit-only")
        .source(include_str!("worker_cases/detached.js"))
        .check(Verdict::Sample);
}

/// Matching replies and output cannot hide missing, extra or reordered requests.
#[test]
fn requests() {
    for (before, after) in [("--short", "--long"), ("exec_command", "write_stdin")] {
        Fixture::read("status")
            .replace(before, after)
            .check(Verdict::ErrorContaining("arguments"));
    }
    Fixture::read("status")
        .source(include_str!("worker_cases/skip-request.js"))
        .check(Verdict::Failure);
    Fixture::read("emit-only")
        .source(include_str!("worker_cases/extra-request.js"))
        .check(Verdict::Failure);
    Fixture::read("command-batch-2")
        .replace("lane0", "swap")
        .replace("lane1", "lane0")
        .replace("swap", "lane1")
        .check(Verdict::ErrorContaining("arguments"));
}

/// Even a caught rejection must match the expected reason and settlement order.
#[test]
fn settlements() {
    let mut early = Fixture::read("settled-4");
    early.plan["steps"][0][0] = 0.into();
    early.check(Verdict::ErrorContaining("settlements"));

    let mut fulfilled = Fixture::read("settled-4");
    fulfilled.plan["steps"][1][1] = false.into();
    fulfilled.check(Verdict::Failure);

    let mut rejected = Fixture::read("command-rejection");
    *rejected.buffers.last_mut().unwrap() = Value::from("different failure").to_string();
    rejected.check(Verdict::ErrorContaining("settlements"));
}

/// Check each emission's type and content, and writes the guest never reads back.
#[test]
fn observations() {
    Fixture::read("emit-only")
        .source(include_str!("worker_cases/wrong-text.js"))
        .check(Verdict::Failure);
    Fixture::read("image-block")
        .replace("image(r.", "text(r.")
        .check(Verdict::Failure);
    Fixture::read("process-open")
        .replace(r#"store("job", r.session_id)"#, r#"store("job", 0)"#)
        .check(Verdict::Failure);
    let mut extra = Fixture::read("process-open");
    extra
        .source
        .push_str(include_str!("worker_cases/extra-write.js"));
    extra.check(Verdict::Failure);
}

/// Moving the first barrier preserves peak overlap and the answer but changes the trace.
#[test]
fn barriers() {
    let case = "batch-22x5-deliver";
    for width in ["1", "22"] {
        Fixture::read(case)
            .replace(r#"load("width")"#, width)
            .check(Verdict::ErrorContaining("overlap"));
    }
    Fixture::read(case)
        .replace("j += width", "j += (j ? width : 4)")
        .replace("j + width", "j + (j ? width : 4)")
        .check(Verdict::ErrorContaining("overlap"));
}
