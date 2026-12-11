//! Render small Bazel invocations through the same interface as the report command.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fmt::Write;
use std::fs;
use std::path::PathBuf;

use anyhow::Result;
use jillclimb_report::Run;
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
        let spec = json!({"title":"Demo", "label":"//demo:t", "shards":1, "count":count, "proposals":proposals, "count_files":[]});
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

/// Strict grading, raw passes and unfinished proposals have separate denominators.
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
    let html = render(&run)?;
    for text in [
        "1 / 3",
        "33.33333%",
        "1 / 2 passed",
        "1 conflict · 1 exception",
        "different programs",
    ] {
        assert!(html.contains(text));
    }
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
    let html = render(&run)?;
    for v in [
        "1 / 4",
        "3 unreviewed misses",
        "XPASS",
        "XFAIL",
        "timeout",
        "infrastructure",
    ] {
        assert!(html.contains(v));
    }
    for corrupt in [
        results.replace("1\tb", "2\tb"),
        results.replace("ERROR", "SKIP"),
        results.replace("0\ta", "0\tb"),
    ] {
        f.file("results.tsv", &corrupt)?;
        assert!(f.read().is_err());
    }
    Ok(())
}

/// Small deficits remain visible. No case, review or observation can inject markup.
#[test]
fn rendering() -> Result<()> {
    let mut f = Fixture::new("markup", 25_000, 0)?;
    f.spec["title"] = json!("<script>");
    let mut results = format!("{PRIMARY}<img>\tEXCEPTION\t</code>\n");
    for i in 1..25_000 {
        writeln!(results, "{i}\tPASS\tok")?;
    }
    f.file("results.tsv", &results)?;
    f.file(
        "exceptions.tsv",
        &format!("{EXCEPTIONS}<img>\tEXCEPTION\t</code>\t&'\"\n"),
    )?;
    let html = render(&f.read()?)?;
    assert!(!html.contains("<script>") && !html.contains("<img>"));
    for v in [
        "24,999 / 25,000",
        "99.996%",
        "&lt;script&gt;",
        "&lt;img&gt;",
        "&lt;/code&gt;",
        "&amp;&#39;&quot;",
    ] {
        assert!(html.contains(v));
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
    assert!(render(&f.read()?)?.contains("321 / 321"));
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
    assert!(!render(&run)?.contains("private-data"));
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
    assert!(render(&run)?.contains("2 / 2"));
    f.events[2]["id"]["testResult"]["configuration"]["id"] = json!("another");
    assert!(f.read().is_err());
    Ok(())
}

fn render(run: &Run) -> Result<String> {
    let mut text = Vec::new();
    run.write_html(&mut text)?;
    Ok(String::from_utf8(text)?)
}
