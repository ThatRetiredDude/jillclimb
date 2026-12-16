//! Render strict conformance results from one Bazel invocation, including cached shards.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

const PRIMARY: &str = "case\tverdict\tobservation";
const SUPPLEMENTAL: &str = "ordinal\tcase\tverdict\toutcome\tobservation";
const EXCEPTIONS: &str = "case\tverdict\tobservation\treason";

/// Observations in V8, `JavaScriptCore`, `SpiderMonkey` order. Never grade these.
pub type Comparisons = BTreeMap<String, BTreeMap<String, [String; 3]>>;

/// A completed test invocation with every shard accounted for.
pub struct Run {
    invocation: String,
    started: String,
    actions: usize,
    cached: usize,
    profiles: Vec<Profile>,
}

impl Run {
    /// Load the outputs named by Bazel and reconcile them with the declared profiles.
    pub fn read(events: impl BufRead, catalog: &str) -> Result<Self> {
        let mut start = None;
        let mut finish = None;
        let mut summaries = BTreeMap::new();
        let mut shards = BTreeMap::new();
        let mut cached = 0;
        let mut strict = false;
        for line in events.lines() {
            let event: Value = serde_json::from_str(&line?)?;
            if let Some(s) = event.get("started") {
                ensure!(
                    start.is_none() && s["command"] == "test",
                    "expected one Bazel test invocation"
                );
                start = Some((
                    text(s, "uuid")?.to_owned(),
                    text(s, "startTime")?.to_owned(),
                ));
            } else if let Some(s) = event.get("optionsParsed") {
                ensure!(!strict, "duplicate test options");
                let flags = s["cmdLine"].as_array().context("missing test flags")?;
                let last = |prefix: &str| {
                    flags
                        .iter()
                        .rev()
                        .filter_map(Value::as_str)
                        .find(|s| s.starts_with(prefix))
                };
                strict = last("--compilation_mode=") == Some("--compilation_mode=opt")
                    && last("--test_env=JILLCLIMB_STRICT") == Some("--test_env=JILLCLIMB_STRICT=1");
            } else if let Some(s) = event.get("finished") {
                ensure!(finish.is_none(), "duplicate build result");
                finish = Some(match text(&s["exitCode"], "name")? {
                    "SUCCESS" => true,
                    "TESTS_FAILED" => false,
                    status => bail!("build did not complete: {status}"),
                });
            } else if let Some(s) = event.get("testSummary") {
                let key = &event["id"]["testSummary"];
                let label = text(key, "label")?.to_owned();
                let config = text(&key["configuration"], "id")?.to_owned();
                let result = (
                    config,
                    number(s, "totalRunCount")?,
                    passed(s, "overallStatus")?,
                );
                ensure!(
                    summaries.insert(label, result).is_none(),
                    "duplicate test summary"
                );
            } else if let Some(s) = event.get("testResult") {
                let key = &event["id"]["testResult"];
                ensure!(
                    key["attempt"] == 1 && key["run"] == 1,
                    "expected one attempt per shard"
                );
                let label = text(key, "label")?.to_owned();
                let config = text(&key["configuration"], "id")?.to_owned();
                let index = number(key, "shard")?;
                let result = (config, passed(s, "status")?, outputs(s)?);
                ensure!(
                    shards.insert((label, index), result).is_none(),
                    "duplicate test shard"
                );
                cached += usize::from(
                    s["cachedLocally"] == true || s["executionInfo"]["cachedRemotely"] == true,
                );
            }
        }
        let (invocation, started) = start.context("missing test invocation")?;
        let success = finish.context("missing build result")?;
        ensure!(strict, "report requires -c opt --config=strict");
        let mut run = Self {
            invocation,
            started,
            actions: shards.len(),
            cached,
            profiles: Vec::new(),
        };
        for spec in serde_json::from_str::<Vec<Value>>(catalog)? {
            let label = text(&spec, "label")?;
            let (config, count, ok) = summaries
                .remove(label)
                .with_context(|| format!("missing summary for {label}"))?;
            ensure!(
                count == number(&spec, "shards")?,
                "wrong shard count for {label}"
            );
            let mut files = Vec::new();
            let mut all_passed = true;
            for shard in 1..=count {
                let (id, pass, out) = shards
                    .remove(&(label.to_owned(), shard))
                    .with_context(|| format!("missing {label} shard {shard}"))?;
                ensure!(id == config, "mixed configurations for {label}");
                all_passed &= pass;
                files.push(out);
            }
            ensure!(
                ok == all_passed,
                "shard results disagree with the summary for {label}"
            );
            run.profiles
                .push(Profile::read(&spec, &files, ok).with_context(|| label.to_owned())?);
        }
        ensure!(
            shards.is_empty() && summaries.is_empty() && !run.profiles.is_empty(),
            "suite inventory does not match the catalog"
        );
        ensure!(
            run.passed() == success,
            "suite results disagree with the Bazel build status"
        );
        Ok(run)
    }

    pub fn cached(&self) -> usize {
        self.cached
    }

    pub fn passed(&self) -> bool {
        self.profiles.iter().all(|p| p.ok)
    }

    /// Use only validated IDs. In particular, XPASS is a stale baseline, not a miss.
    pub fn misses(&self) -> Vec<(&str, &str)> {
        let mut cases = Vec::new();
        for profile in &self.profiles {
            for score in [&profile.required, &profile.proposals] {
                for detail in &score.details {
                    if detail.verdict != "XPASS" {
                        cases.push((profile.label.as_str(), detail.id.as_str()));
                    }
                }
            }
        }
        cases
    }

    /// Read only the replay action from this invocation, not stale files in testlogs.
    pub fn attach_comparisons(&mut self, events: impl BufRead) -> Result<()> {
        let mut results: Option<Comparisons> = None;
        for line in events.lines() {
            let event: Value = serde_json::from_str(&line?)?;
            if let Some(result) = event.get("testResult") {
                ensure!(
                    results.is_none()
                        && event["id"]["testResult"]["label"]
                            == "//tests/conformance/report:compare"
                        && result["status"] == "PASSED",
                    "expected one successful comparison action"
                );
                results = Some(serde_json::from_str(&contents(
                    &outputs(result)?,
                    "peers.json",
                )?)?);
            }
        }
        let mut results = results.context("missing comparison action")?;
        for profile in &mut self.profiles {
            for score in [&mut profile.required, &mut profile.proposals] {
                for detail in &mut score.details {
                    if detail.verdict != "XPASS" {
                        let peers = results
                            .get_mut(&profile.label)
                            .and_then(|cases| cases.remove(&detail.id))
                            .with_context(|| format!("missing comparison for {}", detail.id))?;
                        ensure!(
                            peers.iter().all(|s| !s.trim().is_empty()),
                            "empty engine observation"
                        );
                        detail.peers = Some(peers);
                    }
                }
            }
        }
        ensure!(
            results.values().all(BTreeMap::is_empty),
            "unexpected engine comparison"
        );
        Ok(())
    }

    /// Write a self-contained document. Guest-controlled text never becomes markup.
    pub fn write_html(&self, html: &mut impl Write) -> io::Result<()> {
        let n = self.profiles.len();
        let strict = self.profiles.iter().filter(|p| p.ok).count();
        let perfect = self
            .profiles
            .iter()
            .filter(|p| p.required.misses() == 0)
            .count();
        let conflicts: usize = self.profiles.iter().map(|p| p.required.conflicts).sum();
        let exceptions: usize = self.profiles.iter().map(|p| p.required.exceptions).sum();
        let misses: usize = self.profiles.iter().map(|p| p.required.misses()).sum();
        let other = misses - conflicts - exceptions;
        let conflicts = quantity(conflicts, "conflict", "conflicts");
        let exceptions = quantity(
            exceptions,
            "other reviewed exception",
            "other reviewed exceptions",
        );
        let other = quantity(other, "unreviewed miss", "unreviewed misses");
        let misses = digits(misses);
        let mut details = self.profiles.iter().flat_map(|profile| {
            profile
                .required
                .details
                .iter()
                .chain(&profile.proposals.details)
        });
        let comparisons = match details.find(|d| d.verdict != "XPASS") {
            Some(d) if d.peers.is_some() => {
                "<p>Expand a miss to compare Node 24.23.0 (V8), Bun 1.4.5 (JavaScriptCore) and SpiderMonkey 140.8.0. These are shell observations, not grades: some tests expect an error.</p>"
            }
            Some(_) => "<p>Other engines were not run.</p>",
            None => "",
        };
        let css = include_str!("page.css");
        let started = escape(&self.started);
        let when = started
            .trim_end_matches('Z')
            .split('.')
            .next()
            .unwrap_or_default()
            .replace('T', " ");
        write!(
            html,
            r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'">
<title>Conformance results · jillclimb</title>
<style>{css}</style>
</head>
<body>
<main>
<header><strong>jillclimb</strong><time datetime="{started}">{when} UTC</time></header>
<h1>Conformance results</h1>
<dl>
<div><dt>Passed strict grading</dt><dd>{strict} <small>/ {n}</small></dd></div>
<div><dt>Profiles at 100% raw</dt><dd>{perfect} <small>/ {n}</small></dd></div>
<div><dt>Required misses</dt><dd>{misses}</dd></div>
</dl>
<p class="breakdown">{conflicts} · {exceptions} · {other}</p>
<p>Reviewed mismatches pass strict grading but count as raw misses. Each profile uses its own units.</p>
<p><strong>Test262 cutoff: Stage 4.</strong> Published standards and finished proposals count toward the required score. Tests tagged for unfinished proposals still run and appear separately below. Untagged tests, including Annex B and staging, stay required. <a href="https://github.com/tc39/proposals/tree/442c38c9d02aafadd1e2cb43416c777427adf121">Pinned TC39 registry</a></p>
{comparisons}
<section>
<div class="heading">
<h2 id="required">Required profiles</h2>
<label><input type="checkbox" id="gaps"> Gaps only</label>
</div>
<table aria-labelledby="required">
<thead><tr><th scope="col">Profile</th><th scope="col">Passed / required</th><th scope="col">Raw rate</th><th scope="col">Misses</th><th scope="col">Strict</th></tr></thead>
"##
        )?;
        let mut rows: Vec<_> = self.profiles.iter().collect();
        // Keep failures and reviewed misses visible before fully passing profiles.
        rows.sort_by_key(|p| (p.ok, p.required.misses() == 0));
        for p in rows {
            p.row(html)?;
        }
        html.write_all(b"</table>")?;
        if n == strict && n == perfect {
            html.write_all(b"<p class=\"no-gaps\">All profiles passed every required case.</p>")?;
        }
        html.write_all(b"</section>")?;
        for p in &self.profiles {
            let name = escape(&p.title);
            let s = &p.proposals;
            if s.total > 0 {
                write!(
                    html,
                    "<section class=\"proposal\"><h2>Unfinished proposals · {}</h2>\
                    <p><strong>{} / {} passed ({})</strong> · {} missed. These modes are outside the required score.</p>",
                    p.source_link(),
                    digits(s.passed),
                    digits(s.total),
                    s.rate(),
                    digits(s.misses())
                )?;
                s.details(html, &name, &p.label)?;
                html.write_all(b"</section>")?;
            }
        }
        write!(
            html,
            "<footer>Optimized Bazel test · {} · {} cached<br>Invocation <code>{}</code></footer>\n</main></body></html>\n",
            quantity(self.actions, "action", "actions"),
            self.cached,
            escape(&self.invocation)
        )
    }
}

type Files = BTreeMap<String, PathBuf>;

struct Profile {
    title: String,
    source: String,
    label: String,
    ok: bool,
    replays: usize,
    required: Score,
    proposals: Score,
    ungraded: Score,
}

impl Profile {
    fn read(spec: &Value, shards: &[Files], ok: bool) -> Result<Self> {
        let counts = spec["count_files"]
            .as_array()
            .context("missing count file list")?;
        let source = text(spec, "source")?;
        ensure!(
            source.starts_with("https://github.com/"),
            "expected a GitHub source URL"
        );
        let mut p = Self {
            title: text(spec, "title")?.to_owned(),
            source: source.to_owned(),
            label: text(spec, "label")?.to_owned(),
            ok,
            replays: counts.len(),
            required: Score::default(),
            proposals: Score::default(),
            ungraded: Score::default(),
        };
        if !counts.is_empty() {
            ensure!(
                ok && shards.len() == 1,
                "incomplete required assertion suite"
            );
            for name in counts {
                let file = name.as_str().context("invalid count file name")?;
                let count = contents(&shards[0], file)?.parse::<usize>()?;
                ensure!(
                    count > 0 && (p.required.total == 0 || p.required.total == count),
                    "assertion counts differ or are zero"
                );
                p.required.passed = count;
                p.required.total = count;
            }
            return Ok(p);
        }
        // Check exact IDs, not just a count: an incorrect verdict must not
        // silently remove a different test from the required score.
        let mut ungraded = HashSet::new();
        for value in spec["implementation_details"]
            .as_array()
            .context("missing implementation detail list")?
        {
            let id = value.as_str().context("invalid implementation detail ID")?;
            ensure!(
                ungraded.insert(id),
                "duplicate implementation detail ID {id}"
            );
        }
        let mut seen = HashSet::new();
        for shard in shards {
            let results = contents(shard, "results.tsv")?;
            let reviews = if shard.contains_key("exceptions.tsv") {
                contents(shard, "exceptions.tsv")?
            } else {
                EXCEPTIONS.to_owned()
            };
            p.record(&results, &reviews, &mut seen, &mut ungraded)?;
        }
        ensure!(
            p.required.total > 0
                && ungraded.is_empty()
                && seen.len() == number(spec, "count")?
                && p.proposals.total == number(spec, "proposals")?,
            "case inventory does not match the catalog"
        );
        Ok(p)
    }

    fn record(
        &mut self,
        results: &str,
        reviews: &str,
        seen: &mut HashSet<String>,
        ungraded: &mut HashSet<&str>,
    ) -> Result<()> {
        ensure!(results.ends_with('\n'), "truncated results.tsv");
        ensure!(
            reviews == EXCEPTIONS || reviews.ends_with('\n'),
            "truncated exceptions.tsv"
        );
        let mut notes = BTreeMap::new();
        let mut lines = reviews.lines();
        ensure!(
            lines.next() == Some(EXCEPTIONS),
            "invalid exceptions.tsv header"
        );
        for line in lines {
            let fields: Vec<_> = line.split('\t').collect();
            let [id, kind, observation, reason] = fields[..] else {
                bail!("malformed exceptions.tsv row")
            };
            ensure!(
                !reason.trim().is_empty() && !observation.trim().is_empty(),
                "missing exception reason or observation for {id}"
            );
            ensure!(
                notes.insert(id, (kind, observation, reason)).is_none(),
                "duplicate exception for {id}"
            );
        }
        let mut rows = results.lines();
        let ordered = match rows.next() {
            Some(PRIMARY) => false,
            Some(SUPPLEMENTAL) => true,
            _ => bail!("invalid results.tsv header"),
        };
        for row in rows {
            let mut fields = row.split('\t');
            if ordered {
                let ordinal = fields
                    .next()
                    .context("missing case ordinal")?
                    .parse::<usize>()?;
                ensure!(ordinal == seen.len(), "unexpected case ordinal {ordinal}");
            }
            let id = fields.next().context("missing case ID")?;
            ensure!(
                !id.is_empty() && seen.insert(id.to_owned()),
                "duplicate or empty case ID {id}"
            );
            let kind = fields.next().context("missing verdict")?;
            let outcome = if ordered {
                Some(fields.next().context("missing outcome")?)
            } else {
                None
            };
            let observed = fields.next().context("missing observation")?;
            ensure!(fields.next().is_none(), "extra columns for {id}");
            let score = if ungraded.remove(id) {
                ensure!(
                    matches!(
                        (kind, outcome),
                        ("IMPLEMENTATION_DETAIL", Some("pass" | "mismatch"))
                            | (
                                "FAIL",
                                Some("unsupported" | "ambiguous" | "quota" | "timeout")
                            )
                            | ("ERROR", Some("infrastructure"))
                    ),
                    "invalid implementation detail result for {id}"
                );
                &mut self.ungraded
            } else if matches!(kind, "PROPOSAL_PASS" | "PROPOSAL_FAIL") {
                &mut self.proposals
            } else {
                ensure!(
                    kind != "IMPLEMENTATION_DETAIL",
                    "unexpected exclusion for {id}"
                );
                &mut self.required
            };
            score.total += 1;
            let reason = match kind {
                "IMPLEMENTATION_DETAIL" if outcome == Some("mismatch") => {
                    "The observation differs from the upstream expectation."
                }
                "PASS" | "PROPOSAL_PASS" | "IMPLEMENTATION_DETAIL" => {
                    ensure!(
                        outcome.is_none_or(|k| k == "pass"),
                        "outcome contradicts pass verdict for {id}"
                    );
                    score.passed += 1;
                    continue;
                }
                "PROPOSAL_FAIL" => "",
                "EXCEPTION" | "CONFLICT" => {
                    let (verdict, expected, reason) = notes
                        .remove(id)
                        .with_context(|| format!("missing exception for {id}"))?;
                    ensure!(
                        kind == verdict
                            && observed == expected
                            && outcome.is_none_or(|k| k == "mismatch"),
                        "exception does not match result for {id}"
                    );
                    score.conflicts += usize::from(kind == "CONFLICT");
                    score.exceptions += usize::from(kind == "EXCEPTION");
                    reason
                }
                "FAIL" | "XFAIL" | "XPASS" | "ERROR" => {
                    ensure!(!self.ok, "strict grading accepted {kind} for {id}");
                    score.passed += usize::from(kind == "XPASS");
                    outcome.unwrap_or("")
                }
                _ => bail!("unknown verdict {kind} for {id}"),
            };
            score.details.push(Detail {
                id: id.to_owned(),
                verdict: kind.to_owned(),
                observation: observed.to_owned(),
                reason: reason.to_owned(),
                peers: None,
            });
        }
        ensure!(notes.is_empty(), "exception has no matching result");
        Ok(())
    }

    fn source_link(&self) -> String {
        format!(
            r#"<a href="{}">{}</a>"#,
            escape(&self.source),
            escape(&self.title)
        )
    }

    fn row(&self, html: &mut impl Write) -> io::Result<()> {
        let score = &self.required;
        let class = if !self.ok {
            "failed"
        } else if score.misses() > 0 {
            "reviewed"
        } else {
            "perfect"
        };
        let grade = if self.ok { "Passed" } else { "Failed" };
        write!(
            html,
            r#"<tbody class="{class}">
<tr class="score"><th scope="row">{}</th><td data-label="Passed / required">{} / {}</td>
<td data-label="Raw rate">{}</td><td class="misses" data-label="Misses">{}</td><td class="grade" data-label="Strict">{grade}</td></tr>"#,
            self.source_link(),
            digits(score.passed),
            digits(score.total),
            score.rate(),
            digits(score.misses())
        )?;
        if self.replays > 1 {
            write!(
                html,
                r#"<tr><td colspan="5" class="explain"><small>Each assertion passed {} runs and counts once.</small></td></tr>"#,
                self.replays
            )?;
        }
        if !score.details.is_empty() {
            html.write_all(b"<tr><td colspan=\"5\" class=\"explain\">")?;
            score.details(html, &escape(&self.title), &self.label)?;
            html.write_all(b"</td></tr>")?;
        }
        if self.ungraded.total > 0 {
            write!(
                html,
                r#"<tr><td colspan="5" class="explain"><small>Excluded from grading: {} checking implementation-specific error text.</small>"#,
                quantity(self.ungraded.total, "case", "cases"),
            )?;
            self.ungraded
                .details(html, &escape(&self.title), &self.label)?;
            html.write_all(b"</td></tr>")?;
        }
        html.write_all(b"</tbody>\n")
    }
}

#[derive(Default)]
struct Score {
    passed: usize,
    total: usize,
    conflicts: usize,
    exceptions: usize,
    details: Vec<Detail>,
}

impl Score {
    fn misses(&self) -> usize {
        self.total - self.passed
    }

    fn rate(&self) -> String {
        if self.passed == self.total {
            return "100%".into();
        }
        let percent = 100.0 * self.passed as f64 / self.total as f64;
        let rate = format!("{percent:.5}");
        if rate == "100.00000" {
            return "&lt;100%".into();
        }
        format!("{}%", rate.trim_end_matches('0').trim_end_matches('.'))
    }

    fn details(&self, html: &mut impl Write, name: &str, label: &str) -> io::Result<()> {
        if self.details.is_empty() {
            return Ok(());
        }
        let mut categories = Vec::new();
        let other = self.details.len() - self.conflicts - self.exceptions;
        for (n, one, many) in [
            (self.conflicts, "conflict", "conflicts"),
            (self.exceptions, "exception", "exceptions"),
            (other, "case", "cases"),
        ] {
            if n > 0 {
                categories.push(quantity(n, one, many));
            }
        }
        let summary = categories.join(" · ");
        write!(
            html,
            "<details class=\"cases\"><summary aria-label=\"{name}, {summary}\">{summary}</summary><code>{}</code><ul>",
            escape(label)
        )?;
        let mut sorted: Vec<_> = self.details.iter().collect();
        sorted.sort_by_key(|d| (&d.verdict, &d.id));
        for d in sorted {
            write!(
                html,
                "<li><strong>{}</strong> <code>{}</code>",
                escape(&d.verdict),
                escape(&d.id)
            )?;
            if !d.reason.is_empty() {
                write!(html, "<p>{}</p>", escape(&d.reason))?;
            }
            if let Some(peers) = &d.peers {
                write!(
                    html,
                    "<p><b>jillclimb</b>: <code>{}</code></p>",
                    escape(&d.observation)
                )?;
                for (name, result) in ["V8 (Node)", "JavaScriptCore (Bun)", "SpiderMonkey"]
                    .iter()
                    .zip(peers)
                {
                    write!(
                        html,
                        "<p><b>{name}</b>: <code>{}</code></p>",
                        escape(result)
                    )?;
                }
            } else {
                write!(
                    html,
                    "<details><summary>Observation</summary><code>{}</code></details>",
                    escape(&d.observation)
                )?;
            }
            html.write_all(b"</li>")?;
        }
        html.write_all(b"</ul></details>")
    }
}

struct Detail {
    id: String,
    verdict: String,
    observation: String,
    reason: String,
    peers: Option<[String; 3]>,
}

fn text<'a>(object: &'a Value, key: &str) -> Result<&'a str> {
    object[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .with_context(|| format!("missing or invalid {key}"))
}

fn number(object: &Value, key: &str) -> Result<usize> {
    Ok(usize::try_from(
        object[key]
            .as_u64()
            .with_context(|| format!("missing or invalid {key}"))?,
    )?)
}

fn passed(object: &Value, key: &str) -> Result<bool> {
    match text(object, key)? {
        "PASSED" => Ok(true),
        "FAILED" => Ok(false),
        status => bail!("incomplete test result ({status})"),
    }
}

// Never glob bazel-testlogs. Aborted builds can leave old results there.
fn outputs(result: &Value) -> Result<Files> {
    let mut files = Files::new();
    for file in result["testActionOutput"]
        .as_array()
        .context("missing test outputs")?
    {
        if let Some(name) = text(file, "name")?.strip_prefix("test.outputs/") {
            let path = local_file(text(file, "uri")?)?;
            ensure!(
                files.insert(name.to_owned(), path).is_none(),
                "duplicate output {name}"
            );
        }
    }
    Ok(files)
}

fn local_file(uri: &str) -> Result<PathBuf> {
    let path = uri
        .strip_prefix("file://")
        .filter(|path| path.starts_with('/'))
        .context("report requires local test outputs")?;
    let mut bytes = Vec::new();
    let mut chunks = path.split('%');
    bytes.extend_from_slice(chunks.next().unwrap().as_bytes());
    for chunk in chunks {
        let hex = chunk.get(..2).context("incomplete escape in file URI")?;
        bytes.push(u8::from_str_radix(hex, 16)?);
        bytes.extend_from_slice(chunk[2..].as_bytes());
    }
    Ok(OsString::from_vec(bytes).into())
}

fn contents(files: &Files, name: &str) -> Result<String> {
    let path = files
        .get(name)
        .with_context(|| format!("missing test output {name}"))?;
    fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn digits(n: usize) -> String {
    let mut s = n.to_string();
    let mut end = s.len();
    while end > 3 {
        end -= 3;
        s.insert(end, ',');
    }
    s
}

fn quantity(n: usize, single: &str, multiple: &str) -> String {
    let noun = if n == 1 { single } else { multiple };
    format!("{} {noun}", digits(n))
}
