#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fmt::Write;
use std::fs;
use std::path::Path;
use std::process::Command;

use jillclimb_harness::{Ordered, Result, Suite};

const SMALL: (usize, usize, &str) = (4, 33, "564f36ba39a54150");
const LARGE: (usize, usize, &str) = (16, 129, "fc314ba62e714f24");

/// Force the second reply to arrive first and reuse every worker. A transport
/// failure must reject the run, preserve its prefix and close the request stream.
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

    for (mode, error, count) in [
        ("silent", "invalid or missing response", 1),
        ("malformed", "invalid or missing response", 1),
        ("extra", "unexpected trailing response", 2),
        ("nonzero", "incomplete suite", 2),
        ("ordinary", "case inventory differs", 2),
    ] {
        let mut suite = Ordered::start()?;
        suite.submit("ordinary", parts, "1".to_owned(), "ok 1")?;
        suite.submit(mode, parts, "2".to_owned(), "ok 2")?;
        let message = suite.finish().unwrap_err().to_string();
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
        1\tFAIL\tok\n\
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
        for control in ["silent", "duplicate", "failure", "skipped"] {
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
