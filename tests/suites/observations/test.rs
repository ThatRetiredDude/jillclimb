//! Public evaluator, comparison and accounting controls. No upstream cases.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use jillclimb_interpreter::BindingError;
use jillclimb_interpreter::CompileError;
use jillclimb_interpreter::bytecode::BytecodeError;
use jillclimb_observations::{Outcome, text};
use jillclimb_subject::{Error, Fault, Observed, Subject};

const DIGEST: &str = "880553fca8fcea94e325ee2cfb48e5a985cc797f39a14cc6d3cedecfeb2ae4d2";
static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Probe {
    dir: PathBuf,
    peer: Command,
}

impl Probe {
    fn new(mode: &str, baseline: &str) -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = PathBuf::from(env::var("TEST_TMPDIR").unwrap()).join(id.to_string());
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("baseline"), baseline).unwrap();
        let mut peer = Command::new(env::var("PEER").unwrap());
        peer.env("CASE_COUNT", "3")
            .env("CASE_DIGEST", DIGEST)
            .env("CASE_SHARDS", "1")
            .env("SUITE", "accounting control")
            .env("ADDITIONAL_STRICT", "0")
            .env("TEST_UNDECLARED_OUTPUTS_DIR", &dir)
            .env("BASELINE", dir.join("baseline"))
            .env("PROBE", mode)
            .env_remove("JILLCLIMB_STRICT");
        Self { dir, peer }
    }

    fn run(&mut self, success: bool) -> String {
        let output = self.peer.output().unwrap();
        assert_eq!(output.status.success(), success, "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn report(&self) -> String {
        fs::read_to_string(self.dir.join("results.tsv")).unwrap()
    }
}

/// Source reordering, baseline drift and malformed shard metadata must
/// fail before execution even when the erroneous ID is on another shard.
#[test]
fn rejects_drift() {
    for (mode, baseline) in [
        ("duplicate", ""),
        ("invalid", ""),
        ("reorder", ""),
        ("single", "stale\n"),
        ("single", "b\nb\n"),
        ("single", "b"),
        ("single", "*\na\n"),
        ("single", "*\n!absent\n"),
        ("single", "b\r\n"),
    ] {
        let mut probe = Probe::new(mode, baseline);
        assert!(!probe.run(false).contains("evaluating"));
        assert!(!probe.dir.join("results.tsv").exists());
    }
    for (key, value) in [
        ("CASE_COUNT", "2"),
        ("CASE_SHARDS", "0"),
        ("CASE_SHARDS", "2"),
        ("TEST_TOTAL_SHARDS", "2"),
        ("JILLCLIMB_STRICT", "0"),
        ("ADDITIONAL_STRICT", ""),
    ] {
        let mut probe = Probe::new("single", "b\n");
        probe.peer.env(key, value);
        assert!(!probe.run(false).contains("evaluating"));
    }
}

/// Strictness and failure-list polarity never change actual observations.
/// Unexpected results and strict failures preserve the full escaped report.
#[test]
fn verdicts() {
    let mut probe = Probe::new("single", "b\n");
    probe.run(true);
    let report = probe.report();
    assert_eq!(report.lines().count(), 4);
    assert!(report.contains("1\tb\tXFAIL\tmismatch\t\"Boolean(false)\\npartial\\toutput\\\\end\""));
    probe.run(false);
    assert_eq!(probe.report(), report);
    for key in ["ADDITIONAL_STRICT", "JILLCLIMB_STRICT"] {
        let mut probe = Probe::new("batch", "*\n!a\n!c\n");
        probe.peer.env(key, "1");
        probe.run(false);
        assert_eq!(probe.report(), report);
    }
    for (baseline, expected) in [
        ("", report.replace("XFAIL", "FAIL")),
        ("*\n", report.replace("PASS", "XPASS")),
    ] {
        let mut probe = Probe::new("batch", baseline);
        probe.run(false);
        assert_eq!(probe.report(), expected);
    }
}

/// Neither missing evidence nor an entire malformed batch can become
/// a known failure or a pass. The next complete batch still runs.
#[test]
fn cannot_waive_errors() {
    for (mode, errors) in [("empty", 1), ("fault", 1), ("missing", 2), ("extra", 2)] {
        let mut probe = Probe::new(mode, "b\n");
        probe.run(false);
        let report = probe.report();
        assert_eq!(report.lines().count(), 4);
        assert_eq!(report.matches("\tERROR\tinfrastructure\t").count(), errors);
        assert!(report.contains("2\tc\tPASS\tpass"));
    }
}

/// Unequal shard sizes cover all ordinals exactly once in inventory order.
#[test]
fn sharding_is_lossless() {
    let mut whole = Probe::new("single", "b\n");
    whole.run(true);
    let mut rows = Vec::new();
    for index in ["0", "1"] {
        let mut probe = Probe::new("batch", "b\n");
        probe
            .peer
            .env("CASE_SHARDS", "2")
            .env("TEST_SHARD_INDEX", index)
            .env("TEST_TOTAL_SHARDS", "2")
            .env("TEST_SHARD_STATUS_FILE", probe.dir.join("ack"));
        let log = probe.run(true);
        assert!(probe.dir.join("ack").exists());
        let report = probe.report();
        assert_eq!(
            report.lines().count() - 1,
            log.matches("evaluating").count()
        );
        rows.extend(report.lines().skip(1).map(str::to_owned));
    }
    assert_eq!(rows, whole.report().lines().skip(1).collect::<Vec<_>>());
}

/// `SameValue` retains signed zero, NaN class, UTF-16 and `BigInt` limbs.
/// Reading an object handle or a symbol tag alone cannot prove equality.
#[test]
fn primitive_comparisons() {
    let s = Subject::new().unwrap();
    for (source, expected) in [
        ("null", Observed::Null),
        ("void 0", Observed::Undefined),
        ("-0", Observed::Number(-0.0)),
        ("0/0", Observed::Number(-f64::NAN)),
        (r"'\uDC00'", Observed::String(vec![0xdc00])),
        (
            "-4294967297n",
            Observed::BigInt {
                negative: true,
                words: vec![1, 1],
            },
        ),
    ] {
        let result = Outcome::compare(s.script(source), &expected);
        assert!(matches!(result, Outcome::Pass(_)), "{result:?}");
    }
    assert_eq!(text(&[0xdc00]), "[56320]");
    assert_eq!(text(&[0xfffd]), "\"�\"");
    for (source, expected) in [
        ("0", Observed::Number(-0.0)),
        ("0n", Observed::Number(0.0)),
        (r"'\uDC00'", Observed::String(vec![0xfffd])),
        ("null", Observed::Undefined),
        ("throw 3", Observed::Number(3.0)),
    ] {
        let result = Outcome::compare(s.script(source), &expected);
        assert!(matches!(result, Outcome::Mismatch(_)), "{result:?}");
    }
    for source in ["({})", "Symbol()"] {
        let handle = s.script(source).unwrap();
        assert!(matches!(
            Outcome::compare(s.script(source), &handle),
            Outcome::Ambiguous(_)
        ));
    }
}

/// An unresolved module cannot match expected normal completion.
#[test]
fn pending_module() {
    let subject = Subject::new().unwrap();
    let pending = subject.run(jillclimb_subject::Grants::default(), |s| {
        s.module("await new Promise(() => {});", &[])
    });
    assert_eq!(
        Outcome::compare(pending.result, &Observed::Undefined),
        Outcome::Ambiguous("PendingModule".into())
    );
}

/// A correct comparison must still fail after an unhandled rejection.
/// Preserve the raw typed result without exposing the detached reason.
#[test]
fn comparison_withholds_detached_rejections() {
    let subject = Subject::new().unwrap();
    let normal = subject.run(jillclimb_subject::Grants::default(), |s| {
        s.script("Promise.reject('private'); 42;")
    });
    assert!(matches!(
        normal.withheld(),
        Some(Ok(Observed::Number(42.0)))
    ));
    let denied = Outcome::Ambiguous("UnhandledRejection".into());
    assert_eq!(
        Outcome::compare(normal.result, &Observed::Number(42.0)),
        denied
    );
    let thrown = subject.run(jillclimb_subject::Grants::default(), |s| {
        s.module("await 0; Promise.reject('private'); throw -0;", &[])
    });
    assert!(matches!(thrown.withheld(),
        Some(Err(Error::Throw(None, Observed::Number(n)))) if n.to_bits()==(-0.0_f64).to_bits()));
    assert_eq!(Outcome::from(thrown.result.unwrap_err()), denied);
}

/// An equal value at the end of a script cannot earn credit while
/// runnable callbacks could change the outcome.
#[test]
fn queued_callback_withholds_a_match() {
    let subject = Subject::new().unwrap();
    let result = subject.script("Promise.resolve().then(() => {throw 1;}); 42;");
    assert_eq!(
        Outcome::compare(result, &Observed::Number(42.0)),
        Outcome::Ambiguous("ReadyJob".into())
    );
}

/// Impossible `BigInt` widths exercise a representation bound. It cannot
/// match a guest error. Invalid state, capacity and cancellation stay fatal.
#[test]
fn bound_is_distinct_from_host_failure() {
    let s = Subject::new().unwrap();
    let result = s.script("BigInt.asUintN(9007199254740991, -1n)");
    assert!(matches!(result, Err(Error::Fault(Fault::Overflow))));
    assert_eq!(
        Outcome::compare(result, &Observed::Undefined),
        Outcome::Unsupported("Fault(Overflow): representation bound exceeded".into())
    );
    for fault in [Fault::Capacity, Fault::InvalidState, Fault::Cancelled] {
        assert!(matches!(
            Outcome::from(Error::Fault(fault)),
            Outcome::Infrastructure(_)
        ));
    }
    assert!(matches!(
        Outcome::from(Error::OutputLimit),
        Outcome::Quota(_)
    ));
    assert!(matches!(Outcome::from(Error::Timeout), Outcome::Timeout(_)));
    assert!(matches!(
        Outcome::from(Error::Unsupported),
        Outcome::Unsupported(_)
    ));
}

/// Compilation and execution preserve the cause of each bytecode fault.
/// None can satisfy an expected syntax error or guest exception.
#[test]
fn bytecode_faults_are_infrastructure_errors() {
    for cause in [
        BytecodeError::Layout,
        BytecodeError::Incomplete,
        BytecodeError::ForeignPatch,
        BytecodeError::StalePatch,
        BytecodeError::Encoding,
        BytecodeError::Constant,
        BytecodeError::Function,
        BytecodeError::Operand,
        BytecodeError::ControlFlow,
        BytecodeError::Module,
        BytecodeError::Pattern,
        BytecodeError::WorkMismatch,
    ] {
        let compile_error = CompileError::from(Fault::Bytecode(cause));
        for error in [
            Error::from(compile_error),
            Error::from(Fault::Bytecode(cause)),
        ] {
            assert!(matches!(error, Error::Fault(Fault::Bytecode(actual)) if actual == cause));
            assert!(matches!(Outcome::from(error), Outcome::Infrastructure(_)));
        }
    }
}

/// A host binding rejection cannot satisfy a guest error expectation.
/// Preserve the original cause and invalidate the observation.
#[test]
fn rejected_shared_request_invalidates_the_observation() {
    let error = Error::from(Fault::SharedBinding(BindingError::WrongArgument));
    assert!(matches!(
        error,
        Error::Fault(Fault::SharedBinding(BindingError::WrongArgument))
    ));
    assert!(matches!(Outcome::from(error), Outcome::Infrastructure(_)));
}
