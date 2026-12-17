//! Summarize small Bazel invocations through the same interface as the report command.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fmt::Write;
use std::fs;
use std::path::PathBuf;

use anyhow::Result;
use jillclimb_report::{Run, aggregate};
use serde_json::{Value, json};

const PRIMARY: &str = "case\tverdict\tobservation\n";
const SUPPLEMENTAL: &str = "ordinal\tcase\tverdict\toutcome\tobservation\n";
const EXCEPTIONS: &str = "case\tverdict\tobservation\treason\n";

struct Fixture {
    dir: PathBuf,
    events: Vec<Value>,
    spec: Value,
}

impl Fixture {
    fn new(name: &str, count: usize, proposals: usize) -> Result<Self> {
        let dir = PathBuf::from(env::var_os("TEST_TMPDIR").unwrap()).join(name);
        fs::create_dir(&dir)?;
        let id =
            json!({"configuration":{"id":"opt"},"label":"//demo:t","run":1,"shard":1,"attempt":1});
        let events = vec![
            json!({"started":{"uuid":"abc","command":"test","startTime":"2026-01-01T04:40:00Z","optionsDescription":"private-data"}}),
            json!({"optionsParsed":{"cmdLine":["--compilation_mode=opt","--test_env=JILLCLIMB_STRICT=1"]}}),
            json!({"id":{"testResult":id},"testResult":{"status":"PASSED","cachedLocally":true,"testActionOutput":[]}}),
            json!({"id":{"testSummary":id},"testSummary":{"overallStatus":"PASSED","totalRunCount":1}}),
            json!({"finished":{"exitCode":{"name":"SUCCESS"}}}),
        ];
        let spec = json!({
            "title":"Demo", "label":"//demo:t", "shards":1, "count":count, "proposals":proposals, "count_files":[],
            "implementation_details":[], "merged_corrections":{}, "staging":0,
            "source":"https://github.com/tc39/test262/tree/b0f0d0972a66d8d35665c16edba725889faef15b/test",
        });
        Ok(Self { dir, events, spec })
    }

    fn file(&mut self, name: &str, data: &str) -> Result<()> {
        let path = self.dir.join(name);
        if !path.exists() {
            let uri = format!("file://{}", path.display())
                .replace('%', "%25")
                .replace(' ', "%20");
            self.events[2]["testResult"]["testActionOutput"]
                .as_array_mut()
                .unwrap()
                .push(json!({"name":format!("test.outputs/{name}"),"uri":uri}));
        }
        fs::write(path, data)?;
        Ok(())
    }

    fn fail(&mut self) {
        self.events[2]["testResult"]["status"] = json!("FAILED");
        self.events[3]["testSummary"]["overallStatus"] = json!("FAILED");
        self.events[4]["finished"]["exitCode"]["name"] = json!("TESTS_FAILED");
    }

    fn read(&self) -> Result<Run> {
        let data = self
            .events
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        Run::read(data.as_bytes(), &json!([self.spec]).to_string())
    }
}

/// Declared shards carry their own grades, not a profile-wide pass flag.
/// Only complete test failures, not infrastructure faults, can reach the site.
#[test]
fn declared_shards() -> Result<()> {
    let mut f = Fixture::new("declared", 2, 0)?;
    f.spec["shards"] = json!(2);
    let catalog = json!([f.spec]).to_string();
    let dirs = [f.dir.join("t.0"), f.dir.join("t.1")];
    let [first, second] = &dirs;
    fs::create_dir(first)?;
    fs::create_dir(second)?;
    fs::write(first.join("grade"), "PASSED")?;
    fs::write(
        first.join("results.tsv"),
        format!("{PRIMARY}a\tCONFLICT\tx\n"),
    )?;
    fs::write(
        first.join("exceptions.tsv"),
        format!("{EXCEPTIONS}a\tCONFLICT\tx\treviewed\n"),
    )?;
    fs::write(second.join("grade"), "FAILED\n")?;
    fs::write(
        second.join("results.tsv"),
        format!("{PRIMARY}b\tXFAIL\tprivate\n"),
    )?;
    let sha = "0123456789abcdef0123456789abcdef01234567";
    let stable = format!("BUILD_USER private\nSTABLE_JILLCLIMB_COMMIT {sha}\n");
    let run = |inputs: &[PathBuf]| aggregate(&catalog, &stable, "BUILD_TIMESTAMP 1234\n", inputs);
    let report = run(&dirs)?;
    assert_eq!(report["commit"], sha);
    assert_eq!(report["started"], 1_234_000);
    assert!(report.get("cachedShards").is_none());
    assert!(!report.to_string().contains("private"));
    let profile = &report["profiles"][0];
    assert_eq!(profile["strict"], false);
    assert_eq!(
        profile["required"],
        json!({"passed":0, "total":2, "cases":[
            {"id":"a","verdict":"CONFLICT","reason":"reviewed"},
            {"id":"b","verdict":"XFAIL"},
        ]})
    );
    run(&dirs[..1]).unwrap_err();
    run(&[second.clone(), first.clone()]).unwrap_err();
    run(&[first.clone(), second.clone(), second.clone()]).unwrap_err();
    fs::write(first.join("grade"), "FAILED")?;
    run(&dirs).unwrap_err();
    fs::write(first.join("grade"), "PASSED\n")?;
    fs::write(second.join("grade"), "PASSED")?;
    run(&dirs).unwrap_err();
    fs::write(second.join("grade"), "FAILED")?;
    fs::write(
        second.join("results.tsv"),
        format!("{PRIMARY}b\tERROR\tx\n"),
    )?;
    run(&dirs).unwrap_err();
    Ok(())
}

/// Replay counts and a timestamp are required even for an unstamped build.
#[test]
fn declared_replays() -> Result<()> {
    let mut f = Fixture::new("declared-replays", 0, 0)?;
    f.spec["count_files"] = json!(["first", "second"]);
    let catalog = json!([f.spec]).to_string();
    let dirs = [f.dir.join("t.0")];
    let dir = &dirs[0];
    fs::create_dir(dir)?;
    fs::write(dir.join("first"), "321")?;
    let run = |stable, volatile| aggregate(&catalog, stable, volatile, &dirs);
    let timestamp = "BUILD_TIMESTAMP 1234";
    fs::write(dir.join("grade"), "PASSED")?;
    run("", timestamp).unwrap_err();
    fs::write(dir.join("second"), "321")?;
    let report = run("", timestamp)?;
    assert!(report["commit"].is_null());
    assert_eq!(report["profiles"][0]["replays"], 2);
    assert_eq!(report["profiles"][0]["required"]["passed"], 321);
    run("STABLE_JILLCLIMB_COMMIT unknown", timestamp).unwrap_err();
    run("", "").unwrap_err();
    run("", "BUILD_TIMESTAMP 1\nBUILD_TIMESTAMP 2").unwrap_err();
    for grade in ["FAILED", "PASSED\n\n", ""] {
        fs::write(dir.join("grade"), grade)?;
        run("", timestamp).unwrap_err();
    }
    fs::remove_file(dir.join("grade"))?;
    run("", timestamp).unwrap_err();
    Ok(())
}

/// Reviewed misses can pass strict grading while lowering the required pass
/// rate. Unfinished proposals have a separate score.
#[test]
fn reviewed_misses() -> Result<()> {
    let mut f = Fixture::new("review", 5, 2)?;
    f.file("results.tsv", &format!("{PRIMARY}a\tPASS\tok\nb\tCONFLICT\tbad\nc\tEXCEPTION\tx\nd\tPROPOSAL_PASS\tok\ne\tPROPOSAL_FAIL\tbad\n"))?;
    assert!(f.read().is_err());
    let reasons = format!(
        "{EXCEPTIONS}b\tCONFLICT\tbad\topposite expectations\nc\tEXCEPTION\tx\tdifferent programs\n"
    );
    f.file("exceptions.tsv", &reasons)?;
    let run = f.read()?;
    assert!(run.passed());
    let commit = "0123456789abcdef0123456789abcdef01234567";
    assert_eq!(
        run.summary(Some(commit)),
        json!({
            "commit": commit,
            "started": "2026-01-01T04:40:00Z",
            "cachedShards": 1,
            "profiles": [{
                "title":"Demo", "source": f.spec["source"], "strict":true, "replays":0,
                "required":{"passed":1,"total":3,"cases":[
                    {"id":"b","verdict":"CONFLICT","reason":"opposite expectations"},
                    {"id":"c","verdict":"EXCEPTION","reason":"different programs"},
                ]},
                "proposals":{"passed":1,"total":2,"cases":[{"id":"e","verdict":"PROPOSAL_FAIL"}]},
                "staging":{"passed":0,"total":0,"cases":[]},
                "excluded":{"passed":0,"total":0,"cases":[]},
            }]
        })
    );
    for bad in [
        reasons.replace("different programs", " "),
        reasons.replace("bad", "changed"),
        reasons.replace("CONFLICT", "EXCEPTION"),
        format!("{reasons}extra\tCONFLICT\tbad\tunused\n"),
        format!("{reasons}b\tCONFLICT\tbad\tduplicate\n"),
    ] {
        f.file("exceptions.tsv", &bad)?;
        assert!(f.read().is_err());
    }
    Ok(())
}

/// Only an exact reviewed mismatch with a merged upstream correction can
/// leave the denominator. It remains visible without triggering peer replay.
#[test]
fn invalid_test() -> Result<()> {
    let mut f = Fixture::new("invalid-test", 2, 0)?;
    let rows = format!("{PRIMARY}a\tPASS\tok\nb\tINVALID_TEST\tbad\n");
    f.file("results.tsv", &rows)?;
    let note = format!("{EXCEPTIONS}b\tINVALID_TEST\tbad\twrong assertion\n");
    f.file("exceptions.tsv", &note)?;
    assert!(f.read().is_err());
    f.spec["merged_corrections"] = json!({"b":"https://github.com/tc39/test262/pull/5112"});
    assert!(f.read().is_err());
    f.spec["merged_corrections"] = json!({"b":"1ad4043dde692c50c4fe9da7501784ff1526f403"});
    let run = f.read()?;
    assert!(run.passed());
    assert!(run.misses().is_empty());
    let profile = &run.summary(None)["profiles"][0];
    assert_eq!(
        profile["required"],
        json!({"passed":1,"total":1,"cases":[]})
    );
    assert_eq!(
        profile["excluded"],
        json!({"passed":0,"total":1,"cases":[
            {"id":"b","verdict":"INVALID_TEST","reason":"wrong assertion"},
        ]})
    );
    f.file("exceptions.tsv", &note.replace("bad", "other"))?;
    assert!(f.read().is_err());
    f.file("exceptions.tsv", EXCEPTIONS)?;
    assert!(f.read().is_err());
    f.file(
        "results.tsv",
        &rows.replace("INVALID_TEST\tbad", "XPASS\tok"),
    )?;
    f.fail();
    let run = f.read()?;
    assert!(!run.passed());
    assert_eq!(run.summary(None)["profiles"][0]["required"]["total"], 2);
    Ok(())
}

/// `Test262` counts staging cases once. In staging, `FAIL` breaks the strict
/// grade and `PROPOSAL_FAIL` preserves it. Both qualify for peer replay.
#[test]
fn staging() -> Result<()> {
    let mut f = Fixture::new("staging", 5, 2)?;
    let results = format!(
        "{PRIMARY}language/staging/a\tPASS\tok\n\
         staging/b\tPASS\tok\n\
         staging/c\tEXCEPTION\tx\n\
         staging/d\tPROPOSAL_FAIL\ty\n\
         built-ins/e\tPROPOSAL_PASS\tok\n"
    );
    f.file("results.tsv", &results)?;
    f.file(
        "exceptions.tsv",
        &format!("{EXCEPTIONS}staging/c\tEXCEPTION\tx\tmissing prerequisite\n"),
    )?;
    // The same paths in another suite have no special meaning.
    assert_eq!(
        f.read()?.summary(None)["profiles"][0]["required"]["total"],
        3
    );

    let label = "//tests/conformance:test262";
    f.spec["label"] = json!(label);
    f.events[2]["id"]["testResult"]["label"] = json!(label);
    f.events[3]["id"]["testSummary"]["label"] = json!(label);
    assert!(f.read().is_err());
    f.spec["staging"] = json!(3);
    let run = f.read()?;
    let summary = run.summary(None);
    let profile = &summary["profiles"][0];
    assert_eq!(
        profile["required"],
        json!({"passed":1,"total":1,"cases":[]})
    );
    assert_eq!(
        profile["proposals"],
        json!({"passed":1,"total":1,"cases":[]})
    );
    assert_eq!(
        profile["staging"],
        json!({"passed":1,"total":3,"cases":[
            {"id":"staging/c","verdict":"EXCEPTION","reason":"missing prerequisite"},
            {"id":"staging/d","verdict":"PROPOSAL_FAIL"},
        ]})
    );
    assert_eq!(run.misses(), [(label, "staging/c"), (label, "staging/d")]);
    f.file(
        "results.tsv",
        &results.replace("staging/b\tPASS", "staging/b\tFAIL"),
    )?;
    assert!(f.read().is_err());
    f.fail();
    assert!(!f.read()?.passed());
    Ok(())
}

/// Engine-specific expectations are visible but cannot earn credit, add
/// misses, trigger peer replay or hide an interrupted worker.
#[test]
fn implementation_details() -> Result<()> {
    let mut f = Fixture::new("implementation", 4, 0)?;
    let rows = format!(
        "{SUPPLEMENTAL}0\ta\tPASS\tpass\tok\n1\tb\tIMPLEMENTATION_DETAIL\tpass\tok\n\
         2\tc\tIMPLEMENTATION_DETAIL\tmismatch\tother wording\n3\td\tCONFLICT\tmismatch\tx\n"
    );
    f.file("results.tsv", &rows)?;
    f.file(
        "exceptions.tsv",
        &format!("{EXCEPTIONS}d\tCONFLICT\tx\treviewed\n"),
    )?;
    for ids in [
        json!([]),
        json!(["a", "b"]),
        json!(["b", "c", "c"]),
        json!(["b", "c", "missing"]),
    ] {
        f.spec["implementation_details"] = ids;
        assert!(f.read().is_err());
    }
    f.spec["implementation_details"] = json!(["b", "c"]);
    let run = f.read()?;
    assert!(run.passed());
    assert_eq!(run.misses(), [("//demo:t", "d")]);
    let profile = &run.summary(None)["profiles"][0];
    assert_eq!(profile["required"]["passed"], 1);
    assert_eq!(profile["required"]["total"], 2);
    assert_eq!(
        profile["excluded"],
        json!({"passed":1,"total":2,"cases":[
            {"id":"b","verdict":"IMPLEMENTATION_DETAIL","reason":"pass"},
            {"id":"c","verdict":"IMPLEMENTATION_DETAIL","reason":"mismatch"},
        ]})
    );
    assert!(!profile.to_string().contains("other wording"));
    for bad in [
        rows.replace("IMPLEMENTATION_DETAIL\tpass", "PASS\tpass"),
        rows.replace(
            "IMPLEMENTATION_DETAIL\tmismatch",
            "IMPLEMENTATION_DETAIL\ttimeout",
        ),
    ] {
        f.file("results.tsv", &bad)?;
        assert!(f.read().is_err());
    }
    let interrupted = rows.replace("IMPLEMENTATION_DETAIL\tmismatch", "ERROR\tinfrastructure");
    f.file("results.tsv", &interrupted)?;
    assert!(f.read().is_err());
    f.fail();
    let failed = f.read()?;
    assert!(!failed.passed());
    assert_eq!(failed.misses(), [("//demo:t", "d")]);
    let profile = &failed.summary(None)["profiles"][0];
    assert_eq!(profile["strict"], false);
    assert_eq!(
        profile["excluded"]["cases"][1],
        json!({"id":"c","verdict":"ERROR","reason":"infrastructure"})
    );
    Ok(())
}

/// Every suite in the real report links to a commit, never a moving branch.
#[test]
fn pinned_catalog() -> Result<()> {
    let entries: Vec<Value> = serde_json::from_str(include_str!("catalog.json"))?;
    assert!(!entries.is_empty());
    for entry in entries {
        let url = entry["source"].as_str().unwrap();
        let mut parts = url.strip_prefix("https://github.com/").unwrap().split('/');
        assert!(matches!(parts.nth(2), Some("tree" | "blob")), "{url}");
        let revision = parts.next().unwrap();
        assert_eq!(revision.len(), 40, "{url}");
        assert!(revision.bytes().all(|b| b.is_ascii_hexdigit()), "{url}");
    }
    Ok(())
}

/// Never treat an absent or executable URL as an upstream link.
#[test]
fn upstream_links() -> Result<()> {
    let mut f = Fixture::new("upstream", 1, 0)?;
    f.file("results.tsv", &format!("{PRIMARY}a\tPASS\tok\n"))?;
    for bad in [Value::Null, json!("javascript:alert(1)"), json!("")] {
        f.spec["source"] = bad;
        assert!(f.read().is_err());
    }
    Ok(())
}

/// Peer observations for reviewed mismatches and proposal misses stay private
/// and cannot change the score. A stale baseline on a pass needs no replay.
#[test]
fn comparisons() -> Result<()> {
    let mut f = Fixture::new("compare", 5, 1)?;
    f.file(
        "results.tsv",
        &format!(
            "{PRIMARY}a\tPASS\tok\nb\tCONFLICT\tx\nc\tXPASS\tok\nd\tFAIL\ty\ne\tPROPOSAL_FAIL\tz\n"
        ),
    )?;
    f.file(
        "exceptions.tsv",
        &format!("{EXCEPTIONS}b\tCONFLICT\tx\tconflict\n"),
    )?;
    f.fail();
    let run = f.read()?;
    assert_eq!(
        run.misses(),
        [("//demo:t", "b"), ("//demo:t", "d"), ("//demo:t", "e")]
    );
    let path = f.dir.join("peers.json");
    let event = json!({
        "id":{"testResult":{"label":"//tests/conformance/report:compare"}},
        "testResult":{"status":"PASSED","testActionOutput":[
            {"name":"test.outputs/peers.json","uri":format!("file://{}", path.display())}
        ]}
    })
    .to_string();
    let mut replies = json!({"//demo:t": {
        "e": ["<script>", "timed out", "unhandled rejection"],
        "b": ["accepted", "accepted", "accepted"],
        "d": ["TypeError", "SyntaxError", "Unavailable: exit 1"]
    }});
    fs::write(&path, replies.to_string())?;
    let before = run.summary(None);
    let comparisons = run.comparisons(event.as_bytes())?;
    assert!(!run.passed());
    assert_eq!(before, run.summary(None));
    assert_eq!(before["profiles"][0]["required"]["passed"], 2);
    assert_eq!(before["profiles"][0]["proposals"]["passed"], 0);
    assert_eq!(
        before["profiles"][0]["required"]["cases"][1],
        json!({"id":"c","verdict":"XPASS"})
    );
    assert!(!before.to_string().contains("<script>"));
    let cases = &comparisons["//demo:t"];
    assert_eq!(cases["b"]["reason"], "conflict");
    assert_eq!(cases["b"]["jillclimb"], "x");
    assert_eq!(cases["d"]["spidermonkey"], "Unavailable: exit 1");
    assert_eq!(cases["e"]["v8"], "<script>");
    assert_eq!(cases["e"]["javascriptcore"], "timed out");
    assert_eq!(cases["e"]["verdict"], "PROPOSAL_FAIL");
    replies["//demo:t"]["a"] = replies["//demo:t"]["b"].clone();
    fs::write(&path, replies.to_string())?;
    f.read()?.comparisons(event.as_bytes()).unwrap_err();
    replies["//demo:t"].as_object_mut().unwrap().remove("b");
    fs::write(&path, replies.to_string())?;
    f.read()?.comparisons(event.as_bytes()).unwrap_err();
    Ok(())
}

/// A stale declaration can fail strict grading even when the case passed.
#[test]
fn failed_grade() -> Result<()> {
    let mut f = Fixture::new("outcomes", 4, 0)?;
    let results = format!(
        "{SUPPLEMENTAL}0\ta\tXPASS\tpass\tok\n1\tb\tXFAIL\tmismatch\tx\n2\tc\tFAIL\ttimeout\ty\n3\td\tERROR\tinfrastructure\tz\n"
    );
    f.file("results.tsv", &results)?;
    assert!(f.read().is_err());
    f.fail();
    let run = f.read()?;
    assert!(!run.passed());
    let profile = &run.summary(None)["profiles"][0];
    assert_eq!(profile["strict"], false);
    assert_eq!(
        profile["required"],
        json!({"passed":1,"total":4,"cases":[
            {"id":"a","verdict":"XPASS","reason":"pass"},
            {"id":"b","verdict":"XFAIL","reason":"mismatch"},
            {"id":"c","verdict":"FAIL","reason":"timeout"},
            {"id":"d","verdict":"ERROR","reason":"infrastructure"},
        ]})
    );
    for corrupt in [
        results.replace("1\tb", "2\tb"),
        results.replace("ERROR", "SKIP"),
        results.replace("0\ta", "0\tb"),
        results.replace("timeout", "private observation"),
        results.replace("infrastructure", "pass"),
    ] {
        f.file("results.tsv", &corrupt)?;
        assert!(f.read().is_err());
    }
    Ok(())
}

/// Publish the exception ID, verdict and reviewed reason. Keep the raw
/// observation and ordinary passing IDs private.
#[test]
fn public_metadata() -> Result<()> {
    let mut f = Fixture::new("markup", 25_000, 0)?;
    let mut results = format!("{PRIMARY}<img>\tEXCEPTION\t</code>\n");
    for i in 1..25_000 {
        writeln!(results, "ordinary-{i}\tPASS\tok")?;
    }
    f.file("results.tsv", &results)?;
    f.file(
        "exceptions.tsv",
        &format!("{EXCEPTIONS}<img>\tEXCEPTION\t</code>\t&'\"\n"),
    )?;
    let summary = f.read()?.summary(None);
    let required = &summary["profiles"][0]["required"];
    assert_eq!(required["passed"], 24_999);
    assert_eq!(required["total"], 25_000);
    assert_eq!(
        required["cases"],
        json!([{"id":"<img>","verdict":"EXCEPTION","reason":"&'\""}])
    );
    let data = summary.to_string();
    for private in ["ordinary-", "</code>", "//demo:t", "private-data"] {
        assert!(!data.contains(private));
    }
    Ok(())
}

/// All replays must pass with an identical nonzero count. They count once.
#[test]
fn assertion_counts() -> Result<()> {
    let mut f = Fixture::new("replays", 0, 0)?;
    f.spec["count_files"] = json!(["first", "second"]);
    f.file("first", "321")?;
    assert!(f.read().is_err());
    for wrong in ["0", "320", ""] {
        f.file("second", wrong)?;
        assert!(f.read().is_err());
    }
    f.file("second", "321")?;
    let profile = &f.read()?.summary(None)["profiles"][0];
    assert_eq!(profile["replays"], 2);
    assert_eq!(profile["required"]["passed"], 321);
    assert_eq!(profile["required"]["total"], 321);
    f.fail();
    assert!(f.read().is_err());
    Ok(())
}

/// Complete files left by an interrupted or partial run cannot produce a green report.
#[test]
fn bazel_invocation() -> Result<()> {
    let mut f = Fixture::new("rows %1", 1, 0)?;
    for bad in [PRIMARY, "case\tverdict\tobservation\na\tPASS\tok"] {
        f.file("results.tsv", bad)?;
        assert!(f.read().is_err());
    }
    f.file("results.tsv", &format!("{PRIMARY}a\tPASS\tok\n"))?;
    let run = f.read()?;
    assert!(run.passed());
    assert_eq!(run.cached(), 1);
    assert!(run.summary(None)["commit"].is_null());
    for i in 0..f.events.len() {
        let entry = f.events.remove(i);
        assert!(f.read().is_err());
        f.events.insert(i, entry.clone());
        f.events.push(entry);
        assert!(f.read().is_err());
        f.events.pop();
    }
    f.events[3]["testSummary"]["overallStatus"] = json!("INCOMPLETE");
    f.events[4]["finished"]["exitCode"]["name"] = json!("INTERRUPTED");
    assert!(f.read().is_err());
    Ok(())
}

/// Shards may finish out of order, but must partition the same profile exactly once.
#[test]
fn shard_inventory() -> Result<()> {
    let mut f = Fixture::new("partition", 2, 0)?;
    f.spec["shards"] = json!(2);
    f.events[3]["testSummary"]["totalRunCount"] = json!(2);
    f.file(
        "results.tsv",
        &format!("{SUPPLEMENTAL}0\ta\tPASS\tpass\tok\n"),
    )?;
    assert!(f.read().is_err());

    let mut second = f.events[2].clone();
    second["id"]["testResult"]["shard"] = json!(2);
    second["testResult"]["cachedLocally"] = json!(false);
    let uri = &mut second["testResult"]["testActionOutput"][0]["uri"];
    *uri = json!(format!("{}.2", uri.as_str().unwrap()));
    f.events.insert(2, second);
    let path = f.dir.join("results.tsv.2");
    fs::write(&path, format!("{SUPPLEMENTAL}1\ta\tPASS\tpass\tok\n"))?;
    assert!(f.read().is_err());
    fs::write(&path, format!("{SUPPLEMENTAL}1\tb\tPASS\tpass\tok\n"))?;
    let run = f.read()?;
    assert_eq!(run.cached(), 1);
    assert_eq!(run.summary(None)["profiles"][0]["required"]["passed"], 2);
    f.events[2]["id"]["testResult"]["configuration"]["id"] = json!("another");
    assert!(f.read().is_err());
    Ok(())
}
