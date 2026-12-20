//! Public evaluator, comparison and accounting controls. No upstream cases.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use jillclimb::BindingError;
use jillclimb::CompileError;
use jillclimb::bytecode::BytecodeError;
use jillclimb_observations::{Outcome, call_batch, text};
use jillclimb_subject::{Error, Fault, Observed, Subject};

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
        fs::write(dir.join("implementation_details"), "").unwrap();
        fs::write(dir.join("exceptions"), "").unwrap();
        let mut peer = Command::new(env::var("PEER").unwrap());
        peer.env("CASE_COUNT", "3")
            .env("CASE_SHARDS", "1")
            .env("SUITE", "accounting control")
            .env("ADDITIONAL_STRICT", "0")
            .env("TEST_UNDECLARED_OUTPUTS_DIR", &dir)
            .env("BASELINE", dir.join("baseline"))
            .env("IMPLEMENTATION_DETAILS", dir.join("implementation_details"))
            .env("SUITE_EXCEPTIONS", dir.join("exceptions"))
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

/// A known failure follows its ID when the adapter changes case order.
#[test]
fn reordered_cases() {
    let mut probe = Probe::new("reorder", "b\n");
    probe.run(true);
    let report = probe.report();
    let mut rows = report.lines().skip(1);
    for expected in ["0\tb\tXFAIL\t", "1\tc\tPASS\t", "2\ta\tPASS\t"] {
        assert!(rows.next().unwrap().starts_with(expected));
    }
    assert!(rows.next().is_none());
}

/// Baseline drift and malformed shard metadata must fail before execution
/// even when the erroneous ID is on another shard.
#[test]
fn rejects_drift() {
    for (mode, baseline) in [
        ("duplicate", ""),
        ("invalid", ""),
        ("stale-dispute", ""),
        ("duplicate-dispute", ""),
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

/// Strict report actions can carry a known failure, but neither a host
/// fault nor a failed final worker check is a grade.
#[test]
fn report_grades() {
    for mode in ["single", "fault", "exit-final"] {
        let mut probe = Probe::new(mode, "b\n");
        let grade = probe.dir.join("grade");
        probe
            .peer
            .env_remove("TEST_TARGET")
            .env("ADDITIONAL_STRICT", "1")
            .env("JILLCLIMB_REPORT_GRADE", &grade);
        probe.run(mode == "single");
        if mode == "single" {
            assert_eq!(fs::read_to_string(grade).unwrap(), "FAILED");
        } else {
            assert!(!grade.exists());
        }
    }
}

/// Implementation details neither earn credit nor require an exact match.
/// Both modes still require a complete and valid comparison.
#[test]
fn implementation_details() {
    for strict in ["0", "1"] {
        let mut probe = Probe::new("single", "");
        probe.peer.env("ADDITIONAL_STRICT", strict);
        fs::write(probe.dir.join("implementation_details"), "a\nb\n").unwrap();
        let log = probe.run(true);
        assert!(log.contains("PASS=1 XPASS=0 XFAIL=0 FAIL=0 ERROR=0 IMPLEMENTATION_DETAIL=2"));
        let report = probe.report();
        assert!(report.contains("0\ta\tIMPLEMENTATION_DETAIL\tpass\t"));
        assert!(report.contains("1\tb\tIMPLEMENTATION_DETAIL\tmismatch\t"));
        assert!(report.contains("2\tc\tPASS\tpass\t"));
    }
    for (mode, verdict) in [
        ("reported-timeout", "FAIL\ttimeout"),
        ("fault", "ERROR\tinfrastructure"),
        ("empty", "ERROR\tinfrastructure"),
    ] {
        let mut probe = Probe::new(mode, "");
        fs::write(probe.dir.join("implementation_details"), "b\n").unwrap();
        probe.run(false);
        assert!(probe.report().contains(&format!("1\tb\t{verdict}\t")));
    }
}

/// Every excluded ID must exist and have exactly one grading policy.
#[test]
fn rejects_invalid_exclusions() {
    for (mode, baseline, exceptions, ids) in [
        ("single", "", "", "missing\n"),
        ("single", "", "", "b\nb\n"),
        ("single", "b\n", "", "b\n"),
        ("single", "", "b\tCONFLICT\tx\tConflict\n", "b\n"),
        ("disputes", "", "", "b\n"),
    ] {
        let mut probe = Probe::new(mode, baseline);
        fs::write(probe.dir.join("implementation_details"), ids).unwrap();
        fs::write(probe.dir.join("exceptions"), exceptions).unwrap();
        assert!(!probe.run(false).contains("evaluating"));
        assert!(!probe.dir.join("results.tsv").exists());
    }
}

/// Both modes keep deliberate mismatches in the denominator. No other
/// observation, timeout, stale ID, or bare assertion of a conflict qualifies.
#[test]
fn exact_exceptions() {
    let row = "b\tEXCEPTION\t\"Boolean(false)\\npartial\\toutput\\\\end\"\tDeliberate mismatch\n";
    for kind in ["EXCEPTION", "CONFLICT"] {
        let row = row.replace("EXCEPTION", kind);
        for strict in ["0", "1"] {
            let mut probe = Probe::new("single", "");
            probe.peer.env("ADDITIONAL_STRICT", strict);
            fs::write(probe.dir.join("exceptions"), &row).unwrap();
            assert!(probe.run(true).contains("PASS=2 XPASS=0"));
            assert!(probe.report().contains(&format!("\tb\t{kind}\tmismatch\t")));
            let evidence = fs::read_to_string(probe.dir.join("exceptions.tsv")).unwrap();
            assert!(evidence.ends_with(&row));
        }
    }
    for (mode, baseline, rows) in [
        ("single", "b\n", row.to_owned()),
        ("disputes", "", row.to_owned()),
        ("single", "", row.repeat(2)),
        ("single", "", row.replacen('b', "stale", 1)),
        ("single", "", row.replace("EXCEPTION", "PASS")),
        ("single", "", row.replace("Deliberate mismatch", "  ")),
        ("single", "", row.replacen('b', "*", 1)),
    ] {
        let mut probe = Probe::new(mode, baseline);
        fs::write(probe.dir.join("exceptions"), rows).unwrap();
        assert!(!probe.run(false).contains("evaluating"));
    }
    for (mode, rows, verdict) in [
        ("single", row.replace("false", "true"), "b\tFAIL"),
        ("single", row.replacen('b', "a", 1), "a\tXPASS"),
        (
            "reported-timeout",
            "b\tEXCEPTION\t\"Timeout\"\tTest\n".into(),
            "b\tFAIL\ttimeout",
        ),
    ] {
        let mut probe = Probe::new(mode, "");
        fs::write(probe.dir.join("exceptions"), rows).unwrap();
        probe.run(false);
        assert!(probe.report().contains(verdict));
    }
}

/// Only a supported match becomes ambiguous. A raw miss, empty response
/// or host fault on a disputed case retains its outcome and full detail.
#[test]
fn disputed_expectations() {
    for strict in [false, true] {
        let mut probe = Probe::new("disputes", "a\nb\n");
        if strict {
            probe.peer.env("ADDITIONAL_STRICT", "1");
        }
        assert!(
            probe
                .run(!strict)
                .contains("PASS=1 XPASS=0 XFAIL=2 FAIL=0 ERROR=0")
        );
        let report = probe.report();
        assert!(report.contains("0\ta\tXFAIL\tambiguous\t\"Boolean(true)\""));
        assert!(
            report.contains("1\tb\tXFAIL\tmismatch\t\"Boolean(false)\\npartial\\toutput\\\\end\"")
        );
        assert_eq!(
            fs::read_to_string(probe.dir.join("disputes.tsv")).unwrap(),
            "case\twithheld\tobservation\treference\n\
             a\ttrue\t\"Boolean(true)\"\tcontrol\n\
             b\tfalse\t\"Boolean(false)\\npartial\\toutput\\\\end\"\tcontrol\n"
        );
    }
    for mode in ["disputed-empty", "disputed-fault"] {
        let mut probe = Probe::new(mode, "a\nb\n");
        probe.run(false);
        assert!(probe.report().contains("1\tb\tERROR\tinfrastructure\t"));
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

/// No trial can turn a crash into a known failure, retry a partial
/// script, or prevent an independent later case from running once.
#[test]
fn worker_exit_preserves_boundaries() {
    for mode in ["exit-single", "exit-group", "exit-batch"] {
        let mut probe = Probe::new(mode, "b\n");
        let log = probe.run(false);
        let evaluations: Vec<_> = log
            .lines()
            .filter_map(|line| line.strip_prefix("evaluating "))
            .collect();
        assert_eq!(evaluations, ["1 / -0 < 0", "2 * 2 === 5", "true"]);
        let report = probe.report();
        assert_eq!(report.lines().count(), 4);
        if mode == "exit-single" {
            assert!(report.contains("0\ta\tPASS\tpass"));
        } else {
            assert!(report.contains("0\ta\tERROR\tinfrastructure"));
        }
        assert!(report.contains("1\tb\tERROR\tinfrastructure"));
        assert!(report.contains("exit status: 91"));
        assert!(report.contains("2\tc\tPASS\tpass"));
    }
}

/// Completed replies for a deadline or host fault retain their original
/// cause. The next independent evaluation belongs to a fresh process.
#[test]
fn reported_fault_retires_worker() {
    for (mode, expected) in [
        ("reported-timeout", "1\tb\tXFAIL\ttimeout\t"),
        ("reported-refusal", "1\tb\tERROR\tinfrastructure\t"),
    ] {
        let mut probe = Probe::new(mode, "b\n");
        let log = probe.run(mode == "reported-timeout");
        let workers: Vec<_> = log
            .lines()
            .filter_map(|line| line.strip_prefix("worker "))
            .collect();
        assert_eq!(workers.len(), 3);
        assert_eq!(workers[0], workers[1]);
        assert_ne!(workers[1], workers[2]);
        let report = probe.report();
        assert!(report.contains(expected) && report.contains("2\tc\tPASS\tpass"));
    }
}

/// A final worker check matters even after transfer of the last raw match.
#[test]
fn failed_final_check_preserves_raw_evidence() {
    let mut probe = Probe::new("exit-final", "b\n");
    probe.run(false);
    let report = probe.report();
    assert!(report.contains("2\tc\tERROR\tinfrastructure"));
    assert!(report.contains("final worker exit"));
    assert!(report.contains("raw Pass") && report.contains("Boolean(true)"));
}

/// Missing replies, wrong IDs and unknown outcomes invalidate the entire
/// message. Keep the validated prefix visible and advance only once.
#[test]
fn malformed_worker_group() {
    for mode in ["wire-id", "wire-kind", "wire-short"] {
        let mut probe = Probe::new(mode, "b\n");
        probe.run(false);
        let report = probe.report();
        assert_eq!(report.lines().count(), 4);
        assert!(report.contains("0\ta\tERROR\tinfrastructure"));
        assert!(report.contains("partial sentinel"));
        assert!(report.contains("1\tb\tERROR\tinfrastructure"));
        assert!(report.contains("2\tc\tPASS\tpass"));
    }
}

/// A failed host reservation blocks execution but preserves every ordinal.
#[test]
fn unavailable_supervisor_never_falls_back_to_unsupervised_execution() {
    let mut probe = Probe::new("batch", "*\n");
    probe.peer.env("JILLCLIMB_WORKER_MEMORY_MIB", "0");
    assert!(!probe.run(false).contains("evaluating"));
    let report = probe.report();
    assert_eq!(report.lines().count(), 4);
    assert_eq!(report.matches("\tERROR\tinfrastructure\t").count(), 3);
}

/// Startup failure delivers EOF before the watchdog expires. No case
/// can be executed or waived when the worker never becomes ready.
#[test]
fn startup_exit_preserves_full_inventory() {
    Probe::new("startup-eof", "").run(true);
    let mut probe = Probe::new("exit-before-ready", "*\n");
    assert!(!probe.run(false).contains("evaluating"));
    let report = probe.report();
    assert_eq!(report.lines().count(), 4);
    for (ordinal, id) in ["a", "b", "c"].iter().enumerate() {
        assert!(report.contains(&format!(
            "{ordinal}\t{id}\tERROR\tinfrastructure\t\"supervisor unavailable: worker start exit status: 1"
        )));
    }
}

/// Even a clean exit after the watchdog fires cannot earn a pass.
#[test]
fn watchdog_restarts_after_stalled_request() {
    Probe::new("watchdog", "").run(true);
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
        (
            include_str!("cases/primitive_comparisons.js"),
            Observed::Null,
        ),
        (
            include_str!("cases/primitive_comparisons_2.js"),
            Observed::Undefined,
        ),
        (
            include_str!("cases/primitive_comparisons_3.js"),
            Observed::Number(-0.0),
        ),
        (
            include_str!("cases/primitive_comparisons_4.js"),
            Observed::Number(-f64::NAN),
        ),
        (
            include_str!("cases/primitive_comparisons_5.js"),
            Observed::String(vec![0xdc00]),
        ),
        (
            include_str!("cases/primitive_comparisons_6.js"),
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
        (
            include_str!("cases/primitive_comparisons_7.js"),
            Observed::Number(-0.0),
        ),
        (
            include_str!("cases/primitive_comparisons_8.js"),
            Observed::Number(0.0),
        ),
        (
            include_str!("cases/primitive_comparisons_5.js"),
            Observed::String(vec![0xfffd]),
        ),
        (
            include_str!("cases/primitive_comparisons.js"),
            Observed::Undefined,
        ),
        (
            include_str!("cases/primitive_comparisons_9.js"),
            Observed::Number(3.0),
        ),
    ] {
        let result = Outcome::compare(s.script(source), &expected);
        assert!(matches!(result, Outcome::Mismatch(_)), "{result:?}");
    }
    for source in [
        include_str!("cases/primitive_comparisons_10.js"),
        include_str!("cases/primitive_comparisons_11.js"),
    ] {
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
        s.module(include_str!("cases/pending_module.js"), &[])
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
        s.script(include_str!(
            "cases/comparison_withholds_detached_rejections.js"
        ))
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
        s.module(
            include_str!("cases/comparison_withholds_detached_rejections_2.js"),
            &[],
        )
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
    let result = subject.script(include_str!("cases/queued_callback_withholds_a_match.js"));
    assert_eq!(
        Outcome::compare(result, &Observed::Number(42.0)),
        Outcome::Ambiguous("ReadyJob".into())
    );
}

/// An impossible `BigInt` result throws a guest `RangeError`. A host
/// representation fault cannot match it or turn into a guest value.
#[test]
fn bound_is_distinct_from_host_failure() {
    let s = Subject::new().unwrap();
    let result = s.script(include_str!("cases/bound_is_distinct_from_host_failure.js"));
    assert!(matches!(
        result,
        Err(Error::Throw(Some(jillclimb::ErrorKind::Range), _))
    ));
    assert!(matches!(
        Outcome::compare(result, &Observed::Undefined),
        Outcome::Mismatch(_)
    ));
    assert_eq!(
        Outcome::compare(Err(Error::Fault(Fault::Overflow)), &Observed::Undefined),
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

fn three_calls(subject: &Subject, source: &str) -> Vec<Outcome> {
    let mut visited = Vec::new();
    let rows = [1.0, 2.0, 3.0];
    let replies = call_batch(
        subject,
        &rows,
        |s| {
            let Observed::Object(function) = s.script(source)? else {
                panic!("missing function")
            };
            Ok(function)
        },
        |session, function, &n| {
            visited.push(n);
            let actual = session.call(function, &[n])?;
            Ok(Outcome::compare(Ok(actual), &Observed::Number(n)))
        },
    );
    assert_eq!(visited, rows);
    replies
}

/// A timeout at row two leaves the earlier match unconfirmed. The last
/// row needs fresh globals, and no invoked row may be silently retried.
#[test]
fn interrupted_batch() {
    let subject = Subject::with_timeout(Duration::from_secs(2)).unwrap();
    let replies = three_calls(&subject, include_str!("cases/interrupted_batch.js"));
    assert!(
        matches!(
            replies.as_slice(),
            [Outcome::Ambiguous(raw), Outcome::Timeout(_), Outcome::Pass(last)]
                if raw.contains("Number(0x3ff0000000000000)") && last == "Number(0x4008000000000000)"
        ),
        "{replies:?}"
    );
}

/// Preserve each raw reply when the session has a detached rejection.
/// Earlier matches still count when a guest throw passes final checks.
#[test]
fn batch_final_checks() {
    let subject = Subject::new().unwrap();
    let replies = three_calls(&subject, include_str!("cases/batch_final_checks.js"));
    for (reply, n) in replies.iter().zip([1.0_f64, 2.0, 3.0]) {
        assert!(matches!(reply, Outcome::Ambiguous(raw)
            if raw.contains("UnhandledRejection") && raw.contains(&format!("{:016x}", n.to_bits()))));
    }
    let replies = three_calls(&subject, include_str!("cases/batch_final_checks_2.js"));
    assert!(matches!(
        replies.as_slice(),
        [Outcome::Pass(_), Outcome::Mismatch(_), Outcome::Pass(_)]
    ));
    let replies = three_calls(&subject, include_str!("cases/batch_final_checks_3.js"));
    assert!(
        matches!(
            replies.as_slice(), [Outcome::Ambiguous(_), Outcome::Ambiguous(raw), Outcome::Pass(_)]
            if raw.contains("UnhandledRejection") && raw.contains("withheld Throw")
        ),
        "{replies:?}"
    );
}

/// Only a completed mismatch can qualify for a reviewed exception.
/// A failed setup or rejection scan must withhold mismatches as well as matches.
#[test]
fn unsettled_mismatches() {
    let subject = Subject::new().unwrap();
    let setup = call_batch(
        &subject,
        &[1, 2],
        |s| s.script(include_str!("cases/unsettled_mismatches.js")),
        |_, _, _| panic!("setup threw"),
    );
    assert_eq!(setup.len(), 2);
    for reply in setup {
        assert!(matches!(reply, Outcome::Ambiguous(raw)
            if raw.contains("Throw") && raw.contains("setup")));
    }
    for script in [
        include_str!("cases/unsettled_batch.js"),
        include_str!("cases/unsettled_batch_2.js"),
    ] {
        let replies = three_calls(&subject, script);
        assert!(matches!(replies.first(), Some(Outcome::Ambiguous(raw))
            if raw.contains("Mismatch") && raw.contains("UnhandledRejection")));
    }
}

/// A shared setup error accounts for each row without retrying. Batch
/// failure details cannot hide missing observations or infrastructure errors.
#[test]
fn batch_infrastructure_failures() {
    let expired = Subject::with_timeout(Duration::ZERO).unwrap();
    let replies = call_batch(
        &expired,
        &[1, 2],
        |s| s.script(include_str!("cases/batch_infrastructure_failures.js")),
        |_, _, _| panic!("interrupted setup"),
    );
    assert_eq!(replies.len(), 2);
    for reply in replies {
        assert!(matches!(reply, Outcome::Timeout(raw) if raw.contains("setup")));
    }

    let subject = Subject::new().unwrap();
    let replies = call_batch(
        &subject,
        &[0, 1],
        |s| s.script(include_str!("cases/batch_infrastructure_failures.js")),
        |_, _, &n| {
            if n == 0 {
                Ok(Outcome::Pass(String::new()))
            } else {
                Err(Error::Fault(Fault::Capacity))
            }
        },
    );
    assert!(matches!(
        replies.as_slice(), [Outcome::Infrastructure(blank), Outcome::Infrastructure(fault)]
        if blank.contains("missing observation") && fault.contains("Capacity")
    ));
}
