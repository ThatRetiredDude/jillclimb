#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fmt::Write;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use jillclimb_case_worker::Worker;
use jillclimb_harness::{Ordered, Result, Suite};
use jillclimb_worker_limits::WorkerLimits;

const SMALL: (usize, usize, &str) = (4, 33, "564f36ba39a54150");
const LARGE: (usize, usize, &str) = (16, 129, "fc314ba62e714f24");

/// Ordered and manual requests must agree. Transport failures preserve
/// the recorded prefix and close the request stream.
#[test]
fn report_order_and_incomplete_runs() -> Result<()> {
    let report = Path::new(&env::var("TEST_UNDECLARED_OUTPUTS_DIR")?).join("results.tsv");
    let parts: &[&[u8]] = &[b"\0\xff\n", b""];
    let mut serial = Suite::start()?;
    for index in 1..=9 {
        let reply = serial.request("ordered", parts)?;
        serial.record(&index.to_string(), reply == format!("ok {index}"), &reply)?;
    }
    serial.finish()?;
    let reference = fs::read(&report)?;

    let mut ordered = Ordered::start()?;
    for index in 1..=9 {
        ordered.submit("ordered", parts, index.to_string(), &format!("ok {index}"))?;
    }
    ordered.finish()?;
    assert_eq!(fs::read(&report)?, reference);

    // Splitting observations from grading must not change the score. Even
    // identical replies cannot cover an absent, reordered or extra ordinal.
    let mut cases = String::new();
    let mut replies = String::new();
    for i in 0..9 {
        let n = i + 1;
        writeln!(cases, "{i}\t{n}\tordered\tok {n}\t\trequired")?;
        writeln!(replies, "{i}\tok {n}")?;
    }
    Ordered::grade(cases.as_bytes(), replies.as_bytes())?;
    assert_eq!(fs::read(&report)?, reference);
    for invalid in [
        replies.replacen("0\tok 1\n", "", 1),
        replies.replacen("1\tok 2", "0\tok 2", 1),
        replies.replacen("0\tok 1", "0\tbogus", 1),
        format!("{replies}9\tok 10\n"),
    ] {
        assert!(Ordered::grade(cases.as_bytes(), invalid.as_bytes()).is_err());
    }

    for (mode, error, count) in [
        ("silent", "invalid or missing response", 1),
        ("malformed", "invalid or missing response", 1),
        ("extra", "unexpected trailing response", 2),
        ("nonzero", "incomplete suite", 2),
        ("ordinary", "case inventory differs", 2),
    ] {
        let mut suite = Ordered::start()?;
        suite.submit("ordinary", parts, "1".to_owned(), "ok 1")?;
        let message = suite
            .submit(mode, parts, "2".to_owned(), "ok 2")
            .and_then(|()| suite.finish())
            .unwrap_err()
            .to_string();
        assert!(message.contains(error), "{mode}: {message}");
        if mode == "malformed" {
            assert!(
                Path::new(&env::var("TEST_TMPDIR")?)
                    .join("malformed-eof")
                    .is_file()
            );
        }
        let prefix = fs::read_to_string(&report)?;
        assert_eq!(prefix.lines().count(), count + 1);
        assert!(reference.starts_with(prefix.as_bytes()));
    }
    Ok(())
}

/// A timed-out lane loses its request, including a late success. A sibling
/// that replied in time keeps its result even when collected after the deadline.
#[test]
fn watchdog_preserves_lanes() -> Result<()> {
    let parts: &[&[u8]] = &[b"\0\xff\n", b""];
    let timeout = Duration::from_secs(2);
    let limits = WorkerLimits::new()?;
    let mut peer = Worker::start(3, 16, timeout, limits)?;
    let mut sibling = Worker::start(7, 16, timeout, limits)?;
    sibling.send("ordinary", parts)?;
    peer.send("late", parts)?;
    assert!(peer.send("ordinary", parts).is_err());
    assert_eq!(peer.receive()?, "timeout");
    assert_eq!(sibling.receive()?, "ok 7");
    peer.send("ordinary", parts)?;
    sibling.send("ordinary", parts)?;
    assert_eq!(peer.receive()?, "ok 19");
    assert_eq!(sibling.receive()?, "ok 23");
    peer.send("stalled", parts)?;
    assert_eq!(peer.receive()?, "timeout");
    peer.send("ordinary", parts)?;
    assert_eq!(peer.receive()?, "ok 51");
    peer.finish()?;
    sibling.finish()
}

/// Shutdown may release an incomplete request. Malformed late replies and
/// protocol errors still invalidate the run. Serial ordinals also survive.
#[test]
fn watchdog_preserves_failures() -> Result<()> {
    let parts: &[&[u8]] = &[b"\0\xff\n", b""];
    let timeout = Duration::from_secs(2);
    let limits = WorkerLimits::new()?;
    let mut peer = Worker::start(1, 1, timeout, limits)?;
    peer.send("stalled", parts)?;
    assert_eq!(peer.receive()?, "timeout");
    peer.send("ordinary", parts)?;
    assert_eq!(peer.receive()?, "ok 2");
    peer.finish()?;
    for (mode, reason) in [
        ("late-invalid", "invalid or missing response"),
        ("late-error", "incomplete suite"),
        ("wrong-lane", "incorrect request receipt"),
        ("unassociated", "invalid or missing response"),
        ("partial-crash", "invalid or missing response"),
    ] {
        let mut peer = Worker::start(1, 1, timeout, limits)?;
        peer.send(mode, parts)?;
        let error = peer.receive().unwrap_err().to_string();
        assert!(error.contains(reason), "{mode}: {error}");
    }
    Ok(())
}

/// Even matching crash or storage outcomes earn zero. Every affected ID
/// appears once and subsequent cases use fresh workers at the right ordinals.
#[test]
fn interrupted_workers() -> Result<()> {
    let dir = Path::new(&env::var("TEST_TMPDIR")?).join("interruptions");
    fs::create_dir(&dir)?;
    let output = probe(&dir, 0, SMALL)?.arg("interruptions").output()?;
    assert!(!output.status.success());
    let errors = String::from_utf8(output.stderr)?;
    for request in [1, 9] {
        assert!(errors.contains(&format!("request {request}: process crash (")));
    }
    let log = String::from_utf8(output.stdout)?;
    assert!(log.contains("PASS=6 XFAIL=0 XPASS=0 FAIL=3 unsupported=0"));
    let original = fs::read_to_string(dir.join("results.tsv"))?;
    assert_eq!(
        original,
        "case\tverdict\tobservation\n\
         1\tFAIL\tcrash\n\
         5\tFAIL\thost-resource\n\
         9\tFAIL\tcrash\n\
         13\tPASS\tthrow TypeError\n\
         17\tPASS\tok 17\n\
         21\tPASS\tok 21\n\
         25\tPASS\tok 25\n\
         29\tPASS\tok 29\n\
         33\tPASS\tok 33\n"
    );
    let single = probe(&dir, 0, SMALL)?
        .arg("interruptions")
        .env("JILLCLIMB_WORKER_MEMORY_MIB", "256")
        .output()?;
    assert!(!single.status.success());
    assert_eq!(fs::read_to_string(dir.join("results.tsv"))?, original);
    let output = probe(&dir, 0, (1, 9, "7fb4d19c6e34b88a"))?
        .arg("paired")
        .output()?;
    assert!(!output.status.success());
    assert!(String::from_utf8(output.stdout)?.contains("PASS=6 XFAIL=0 XPASS=0 FAIL=3"));
    let rows = fs::read_to_string(dir.join("results.tsv"))?;
    assert!(rows.starts_with(
        "case\tverdict\tobservation\n\
         1\tFAIL\thost-resource | ok 2\n\
         2\tFAIL\tcrash | ok 4\n\
         3\tFAIL\ttimeout | ok 6\n\
         4\tPASS\tok 7 | ok 8\n"
    ));
    assert_eq!(rows.lines().count(), 10);
    Ok(())
}

fn probe(
    dir: &Path,
    index: usize,
    (total, count, digest): (usize, usize, &str),
) -> Result<Command> {
    let mut child = Command::new(env::current_dir()?.join(env::var("EMBEDDER")?));
    child
        .arg("--probe-shard")
        .arg(total.to_string())
        .env("TEST_UNDECLARED_OUTPUTS_DIR", dir)
        .env("TEST_TOTAL_SHARDS", total.to_string())
        .env("TEST_SHARD_INDEX", index.to_string())
        .env("TEST_SHARD_STATUS_FILE", dir.join("status"))
        .env("CASE_COUNT", count.to_string())
        .env("CASE_DIGEST", digest);
    Ok(child)
}

/// A strict build can publish a failed grade, but an incomplete run
/// cannot publish any grade and a Bazel test must still fail.
#[test]
fn report_grades() -> Result<()> {
    let dir = Path::new(&env::var("TEST_TMPDIR")?).join("grades");
    fs::create_dir(&dir)?;
    let grade = dir.join("grade");
    let baseline = dir.join("baseline");
    let run = |control: &str| -> Result<Command> {
        let mut command = probe(&dir, 0, SMALL)?;
        command
            .arg(control)
            .env_remove("TEST_TARGET")
            .env("JILLCLIMB_STRICT", "1")
            .env("JILLCLIMB_REPORT_GRADE", &grade)
            .env("BASELINE", &baseline);
        Ok(command)
    };
    for (control, known, expected) in [
        ("ordinary", "", "PASSED"),
        ("failure", "", "FAILED"),
        ("failure", "1\n", "FAILED"),
        ("ordinary", "1\n", "FAILED"),
        ("timeout", "", "FAILED"),
    ] {
        fs::write(&baseline, known)?;
        let output = run(control)?.output()?;
        assert!(output.status.success(), "{output:?}");
        assert_eq!(fs::read_to_string(&grade)?, expected);
        fs::remove_file(&grade)?;
    }
    fs::write(&baseline, "")?;
    for output in [
        run("failure")?.env("TEST_TARGET", "//probe").output()?,
        run("ordinary")?.env_remove("JILLCLIMB_STRICT").output()?,
        run("skipped")?.output()?,
        run("interruptions")?.output()?,
    ] {
        assert!(!output.status.success(), "{output:?}");
        assert!(!grade.exists());
    }
    Ok(())
}

/// Every shard checks all declarations. Only the owner reports the
/// matched exception, and a timeout cannot match even verbatim.
#[test]
fn sharded_exceptions() -> Result<()> {
    let dir = Path::new(&env::var("TEST_TMPDIR")?).join("exceptions");
    fs::create_dir(&dir)?;
    let table = dir.join("table");
    let row = "1\tCONFLICT\tok 1\tOpposing expectation\n";
    fs::write(&table, row)?;
    let run = |index, mode: &str| -> Result<_> {
        Ok(probe(&dir, index, SMALL)?
            .env("SUITE_EXCEPTIONS", &table)
            .env("JILLCLIMB_STRICT", "1")
            .arg(mode)
            .output()?)
    };
    for index in 0..SMALL.0 {
        let output = run(index, "failure")?;
        assert!(output.status.success(), "{output:?}");
        let evidence = fs::read_to_string(dir.join("exceptions.tsv"))?;
        assert_eq!(evidence.ends_with(row), index == 0);
    }
    fs::write(&table, row.replacen('1', "absent", 1))?;
    assert!(!run(1, "failure")?.status.success());
    fs::write(&table, row.replace("ok 1", "timeout"))?;
    assert!(!run(0, "timeout")?.status.success());
    assert!(fs::read_to_string(dir.join("results.tsv"))?.contains("1\tFAIL\ttimeout"));
    Ok(())
}

/// A merged correction covers only its declared mismatch. Passing the old
/// test or changing the observation still requires review.
#[test]
fn invalid_test() -> Result<()> {
    let dir = Path::new(&env::var("TEST_TMPDIR")?).join("invalid-test");
    fs::create_dir(&dir)?;
    let table = dir.join("table");
    let row = "1\tINVALID_TEST\tok 1\twrong assertion\n";
    fs::write(&table, row)?;
    let run = |ids: &str, mode: &str| -> Result<_> {
        Ok(probe(&dir, 0, SMALL)?
            .env("SUITE_EXCEPTIONS", &table)
            .env("MERGED_CORRECTIONS", ids)
            .env("JILLCLIMB_STRICT", "1")
            .arg(mode)
            .output()?)
    };
    for ids in ["", "5", "1\n5"] {
        assert!(!run(ids, "failure")?.status.success());
    }
    assert!(run("1", "failure")?.status.success());
    assert!(fs::read_to_string(dir.join("exceptions.tsv"))?.ends_with(row));
    assert!(!run("1", "ordinary")?.status.success());
    assert!(fs::read_to_string(dir.join("results.tsv"))?.contains("1\tXPASS\tok 1"));
    fs::write(&table, row.replace("ok 1", "other"))?;
    assert!(!run("1", "failure")?.status.success());
    assert!(fs::read_to_string(dir.join("results.tsv"))?.contains("1\tFAIL\tok 1"));
    Ok(())
}

/// Only the three witnessed guest outcomes can cross the worker boundary.
/// They remain raw mismatches under a strict target.
#[test]
fn witnessed_exceptions() -> Result<()> {
    let dir = Path::new(&env::var("TEST_TMPDIR")?).join("witnesses");
    fs::create_dir(&dir)?;
    let table = dir.join("table");
    let rows = "1\tCONFLICT\tverified throw Test262Error\tHarness assertion\n\
        5\tCONFLICT\tverified single unhandled rejection\tCompletion value\n\
        9\tCONFLICT\tverified multiple unhandled rejections\tCaller access\n";
    fs::write(&table, rows)?;
    let run = |mode: &str| -> Result<_> {
        Ok(probe(&dir, 0, SMALL)?
            .env("SUITE_EXCEPTIONS", &table)
            .env("JILLCLIMB_STRICT", "1")
            .arg(mode)
            .output()?)
    };
    let output = run("witness")?;
    assert!(output.status.success(), "{output:?}");
    assert!(fs::read_to_string(dir.join("exceptions.tsv"))?.ends_with(rows));
    assert_eq!(
        fs::read_to_string(dir.join("results.tsv"))?
            .matches("\tCONFLICT\t")
            .count(),
        3
    );
    let invalid = run("invalid-witness")?;
    assert!(!invalid.status.success());
    assert!(String::from_utf8(invalid.stderr)?.contains("invalid or missing response"));
    Ok(())
}

/// Every shard executes exactly its interleaved ordinals, even with an
/// uneven inventory and repeated use of every worker. No child sees an ID.
#[test]
fn complete_shards() -> Result<()> {
    let dir = Path::new(&env::var("TEST_TMPDIR")?).join("complete");
    fs::create_dir(&dir)?;
    for config @ (total, size, digest) in [SMALL, LARGE] {
        let mut seen = vec![false; size];
        for index in 0..total {
            let output = probe(&dir, index, config)?.output()?;
            assert!(output.status.success(), "{output:?}");
            assert!(dir.join("status").is_file());
            fs::remove_file(dir.join("status"))?;
            let mut expected = String::from("case\tverdict\tobservation\n");
            let mut count = 0;
            for i in (index..size).step_by(total) {
                assert!(!seen[i]);
                seen[i] = true;
                let n = i + 1;
                writeln!(expected, "{n}\tPASS\tok {n}")?;
                count += 1;
            }
            assert_eq!(fs::read_to_string(dir.join("results.tsv"))?, expected);
            assert_eq!(
                String::from_utf8(output.stdout)?,
                format!(
                    "unsupported matches=0\ntransport_test: shard {index}/{total}, inventory={size} ({digest}), assigned={count} recorded={count} PASS={count} XFAIL=0 XPASS=0 FAIL=0 unsupported=0\n"
                )
            );
        }
        assert!(seen.into_iter().all(|seen| seen));
    }
    Ok(())
}

/// Proposal misses are visible under strict grading. Unassigned IDs,
/// worker errors and entries in the wrong baseline still invalidate a run.
#[test]
fn proposal_results_and_scope() -> Result<()> {
    let dir = Path::new(&env::var("TEST_TMPDIR")?).join("proposals");
    fs::create_dir(&dir)?;
    let run = |index, control: &str| -> Result<Command> {
        let mut command = probe(&dir, index, SMALL)?;
        command
            .arg(control)
            .env("JILLCLIMB_STRICT", "1")
            .env("PROPOSAL_INVENTORY", "2:7a3b4ff1c765aecd");
        Ok(command)
    };
    let output = run(0, "proposals")?.output()?;
    assert!(output.status.success(), "{output:?}");
    let report = dir.join("results.tsv");
    let rows = fs::read_to_string(&report)?;
    assert!(rows.starts_with(
        "case\tverdict\tobservation\n1\tPROPOSAL_FAIL\tok 1\n5\tPROPOSAL_PASS\tok 5\n9\tPASS\tok 9\n"
    ));
    assert_eq!(rows.lines().count(), 10);

    let bad = run(0, "broken-proposal")?.output()?;
    assert!(!bad.status.success());
    assert!(fs::read_to_string(&report)?.contains("1\tERROR\thost-resource\n"));
    let stale = dir.join("baseline");
    fs::write(&stale, "5\n")?;
    for (key, value) in [
        ("BASELINE", stale.to_str().ok_or("bad path")?),
        ("PROPOSAL_INVENTORY", "2:7a3b4ff1c765aece"),
        ("PROPOSAL_INVENTORY", "1:7a3b4ff1c765aecd"),
    ] {
        // Shard 1 owns neither proposal. It still audits both IDs.
        let bad = run(1, "proposals")?.env(key, value).output()?;
        assert!(!bad.status.success(), "{key}={value}");
    }
    Ok(())
}

/// Only runtime matches lose credit for a missing prerequisite. Preserve
/// all raw replies and require an exact, separate ledger of rejected matches.
#[test]
fn unsupported_matches() -> Result<()> {
    let dir = Path::new(&env::var("TEST_TMPDIR")?).join("matches");
    fs::create_dir(&dir)?;
    let output = probe(&dir, 0, SMALL)?.arg("prerequisites").output()?;
    assert!(!output.status.success());
    let log = String::from_utf8(output.stdout)?;
    assert!(log.contains("unsupported matches=2\n"));
    assert!(log.contains("PASS=6 XFAIL=0 XPASS=0 FAIL=3 unsupported=2"));
    assert_eq!(
        fs::read_to_string(dir.join("unsupported_matches.tsv"))?,
        "case\tobservation\tmissing\n1\tok\tMissing\n5\tthrow TypeError\tFirst,Second\n"
    );
    assert_eq!(
        fs::read_to_string(dir.join("results.tsv"))?,
        "case\tverdict\tobservation\n\
        1\tFAIL\tok missing Missing\n\
        5\tFAIL\tthrow TypeError\n\
        9\tPASS\tparse SyntaxError\n\
        13\tPASS\tresolution SyntaxError\n\
        17\tPASS\tthrow TypeError\n\
        21\tFAIL\tthrow TypeError\n\
        25\tPASS\tok\n\
        29\tPASS\tok\n\
        33\tPASS\tok\n"
    );
    Ok(())
}

/// Only a normal completion with the exact prerequisite veto qualifies.
/// A resolved veto, a different veto or an unsupported throw fails grading.
#[test]
fn prerequisite_exceptions() -> Result<()> {
    let dir = Path::new(&env::var("TEST_TMPDIR")?).join("prerequisite-exceptions");
    fs::create_dir(&dir)?;
    let table = dir.join("reviewed.tsv");
    for (missing, verdict) in [("Missing", "EXCEPTION"), ("Other", "FAIL")] {
        fs::write(
            &table,
            format!(
                "1\tEXCEPTION\tok missing {missing}\treviewed\n\
                 5\tEXCEPTION\tthrow TypeError\tineligible\n\
                 21\tEXCEPTION\tthrow TypeError\tineligible\n\
                 25\tEXCEPTION\tok missing Missing\tresolved\n"
            ),
        )?;
        let output = probe(&dir, 0, SMALL)?
            .arg("prerequisites")
            .env("SUITE_EXCEPTIONS", &table)
            .output()?;
        assert!(!output.status.success());
        let rows = fs::read_to_string(dir.join("results.tsv"))?;
        assert!(rows.contains(&format!("\n1\t{verdict}\tok missing Missing\n")));
        assert!(rows.contains("\n5\tFAIL\tthrow TypeError\n"));
        assert!(rows.contains("\n21\tFAIL\tthrow TypeError\n"));
        assert!(rows.contains("\n25\tXPASS\tok\n"));
        let raw = fs::read_to_string(dir.join("unsupported_matches.tsv"))?;
        assert!(raw.contains("\n1\tok\tMissing\n"));
    }
    Ok(())
}

/// Disputed parse and runtime matches lose credit once. Existing misses
/// and unsupported matches retain their original observations and causes.
#[test]
fn disputed_expectations() -> Result<()> {
    let root = env::var("TEST_TMPDIR")?;
    for strict in [false, true] {
        let dir = Path::new(&root).join(format!("disputes-{strict}"));
        fs::create_dir(&dir)?;
        let baseline = dir.join("baseline");
        fs::write(&baseline, "1\n5\n9\n21\n25\n")?;
        let mut command = probe(&dir, 0, SMALL)?;
        command.arg("disputes").env("BASELINE", &baseline);
        if strict {
            command.env("JILLCLIMB_STRICT", "1");
        } else {
            command.env_remove("JILLCLIMB_STRICT");
        }
        let output = command.output()?;
        assert_eq!(output.status.success(), !strict, "{output:?}");
        if strict {
            assert!(String::from_utf8(output.stderr)?.contains("known failures remain"));
        }
        assert!(
            String::from_utf8(output.stdout)?
                .contains("PASS=4 XFAIL=5 XPASS=0 FAIL=0 unsupported=2")
        );
        assert_eq!(
            fs::read_to_string(dir.join("disputes.tsv"))?,
            "case\twithheld\tobservation\treference\n\
             1\tfalse\t\"ok missing Missing\"\tcontrol\n\
             9\ttrue\t\"parse SyntaxError\"\tcontrol\n\
             21\tfalse\t\"throw TypeError\"\tcontrol\n\
             25\ttrue\t\"ok\"\tcontrol\n"
        );
        assert_eq!(
            fs::read_to_string(dir.join("unsupported_matches.tsv"))?,
            "case\tobservation\tmissing\n1\tok\tMissing\n5\tthrow TypeError\tFirst,Second\n"
        );
    }
    Ok(())
}

/// A missing or altered shard descriptor, stale list, lost response,
/// duplicate ID, incomplete inventory or verdict mismatch invalidates a run.
#[test]
fn invalid_shards() -> Result<()> {
    let dir = Path::new(&env::var("TEST_TMPDIR")?).join("invalid");
    fs::create_dir(&dir)?;
    for name in [
        "TEST_TOTAL_SHARDS",
        "TEST_SHARD_INDEX",
        "TEST_SHARD_STATUS_FILE",
    ] {
        assert!(
            !probe(&dir, 0, SMALL)?
                .env_remove(name)
                .output()?
                .status
                .success()
        );
    }
    for (key, value) in [
        ("TEST_TOTAL_SHARDS", "1"),
        ("TEST_TOTAL_SHARDS", "3"),
        ("TEST_TOTAL_SHARDS", "04"),
        ("TEST_SHARD_INDEX", "4"),
        ("TEST_SHARD_INDEX", "-1"),
        ("TEST_SHARD_INDEX", "01"),
        ("TEST_SHARD_STATUS_FILE", ""),
        ("CASE_COUNT", "32"),
        ("CASE_DIGEST", "0000000000000000"),
    ] {
        assert!(
            !probe(&dir, 0, SMALL)?
                .env(key, value)
                .output()?
                .status
                .success()
        );
    }
    for (config, other) in [(SMALL, "16"), (LARGE, "4")] {
        let swapped = probe(&dir, 0, config)?
            .env("TEST_TOTAL_SHARDS", other)
            .output()?;
        assert!(!swapped.status.success());
        for control in [
            "silent",
            "duplicate",
            "failure",
            "skipped",
            "stale-dispute",
            "duplicate-dispute",
        ] {
            let result = probe(&dir, 0, config)?.arg(control).output()?;
            assert!(!result.status.success(), "{control}: {result:?}");
        }
        let empty = probe(&dir, 1, config)?
            .arg("tiny")
            .env("CASE_COUNT", "1")
            .env("CASE_DIGEST", "07f8bc07b4ba5002")
            .output()?;
        assert!(!empty.status.success());
        assert!(String::from_utf8(empty.stderr)?.contains("incomplete report for assigned cases"));
    }
    let baseline = dir.join("baseline");
    fs::write(&baseline, "stale\n")?;
    assert!(
        !probe(&dir, 1, SMALL)?
            .env("BASELINE", &baseline)
            .output()?
            .status
            .success()
    );
    fs::write(&baseline, "1\n")?;
    assert!(
        probe(&dir, 1, SMALL)?
            .env("BASELINE", &baseline)
            .output()?
            .status
            .success()
    );
    let mut matched = probe(&dir, 0, SMALL)?;
    matched.env("BASELINE", &baseline);
    assert!(!matched.output()?.status.success()); // XPASS
    matched.arg("failure").env("JILLCLIMB_STRICT", "1");
    assert!(!matched.output()?.status.success()); // strict XFAIL
    Ok(())
}

/// A deadline observation is always a miss, recorded once under the
/// original ID even if the expected string accidentally matches it.
#[test]
fn timeouts() -> Result<()> {
    let dir = Path::new(&env::var("TEST_TMPDIR")?).join("timeouts");
    fs::create_dir(&dir)?;
    let output = probe(&dir, 0, SMALL)?.arg("timeout").output()?;
    assert!(!output.status.success());
    let log = String::from_utf8(output.stdout)?;
    assert!(log.contains("PASS=8 XFAIL=0 XPASS=0 FAIL=1 unsupported=0"));
    assert!(log.contains("timeouts=1"));
    let rows = fs::read_to_string(dir.join("results.tsv"))?;
    assert!(rows.starts_with("case\tverdict\tobservation\n1\tFAIL\ttimeout\n"));
    assert_eq!(rows.lines().count(), 10);
    Ok(())
}
