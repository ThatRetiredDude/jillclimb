//! Summarize strict conformance results from declared build outputs or a Bazel test invocation.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::BufRead;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

const PRIMARY: &str = "case\tverdict\tobservation";
const SUPPLEMENTAL: &str = "ordinal\tcase\tverdict\toutcome\tobservation";
const EXCEPTIONS: &str = "case\tverdict\tobservation\treason";

/// Observations in V8, `JavaScriptCore`, `SpiderMonkey` order. Never grade these.
pub type Comparisons = BTreeMap<String, BTreeMap<String, [String; 3]>>;

/// A completed test invocation with every shard accounted for.
pub struct Run {
    started: String,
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
                text(s, "uuid")?;
                start = Some(text(s, "startTime")?.to_owned());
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
                let result = Shard {
                    passed: passed(s, "status")?,
                    files: outputs(s)?,
                };
                ensure!(
                    shards.insert((label, index), (config, result)).is_none(),
                    "duplicate test shard"
                );
                cached += usize::from(
                    s["cachedLocally"] == true || s["executionInfo"]["cachedRemotely"] == true,
                );
            }
        }
        let started = start.context("missing test invocation")?;
        let success = finish.context("missing build result")?;
        ensure!(strict, "report requires -c opt --config=strict");
        let mut run = Self {
            started,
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
            let mut results = Vec::new();
            for shard in 1..=count {
                let (id, result) = shards
                    .remove(&(label.to_owned(), shard))
                    .with_context(|| format!("missing {label} shard {shard}"))?;
                ensure!(id == config, "mixed configurations for {label}");
                results.push(result);
            }
            let profile = Profile::read(&spec, &results).with_context(|| label.to_owned())?;
            ensure!(
                ok == profile.ok,
                "shard results disagree with the summary for {label}"
            );
            run.profiles.push(profile);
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

    /// Publish scores and reviewed case metadata, never observations,
    /// comparison results or build events.
    pub fn summary(&self, commit: Option<&str>) -> Value {
        let profiles: Vec<_> = self.profiles.iter().map(Profile::summary).collect();
        json!({"commit":commit, "started":self.started, "cachedShards":self.cached, "profiles":profiles})
    }

    /// Use only validated IDs. In particular, XPASS is a stale baseline, not a miss.
    pub fn misses(&self) -> Vec<(&str, &str)> {
        let mut cases = Vec::new();
        for profile in &self.profiles {
            for miss in profile.misses() {
                cases.push((profile.label.as_str(), miss.id.as_str()));
            }
        }
        cases
    }

    /// Read only the replay action from this invocation, not stale files in testlogs.
    pub fn comparisons(&self, events: impl BufRead) -> Result<Value> {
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
        let mut comparisons = json!({});
        for profile in &self.profiles {
            for miss in profile.misses() {
                let peers = results
                    .get_mut(&profile.label)
                    .and_then(|cases| cases.remove(&miss.id))
                    .with_context(|| format!("missing comparison for {}", miss.id))?;
                ensure!(
                    peers.iter().all(|s| !s.trim().is_empty()),
                    "empty engine observation"
                );
                comparisons[&profile.label][&miss.id] = json!({
                    "verdict": miss.verdict,
                    "reason": miss.reason,
                    "jillclimb": miss.observation,
                    "v8": peers[0],
                    "javascriptcore": peers[1],
                    "spidermonkey": peers[2],
                });
            }
        }
        ensure!(
            results.values().all(BTreeMap::is_empty),
            "unexpected engine comparison"
        );
        Ok(comparisons)
    }
}

type Files = BTreeMap<String, PathBuf>;

struct Shard {
    files: Files,
    passed: bool,
}

struct Profile {
    title: String,
    source: String,
    label: String,
    ok: bool,
    replays: usize,
    required: Score,
    staging: Score,
    proposals: Score,
    excluded: Score,
}

impl Profile {
    fn read(spec: &Value, shards: &[Shard]) -> Result<Self> {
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
            ok: shards.iter().all(|s| s.passed),
            replays: counts.len(),
            required: Score::default(),
            staging: Score::default(),
            proposals: Score::default(),
            excluded: Score::default(),
        };
        if !counts.is_empty() {
            ensure!(
                p.ok && shards.len() == 1,
                "incomplete required assertion suite"
            );
            for name in counts {
                let file = name.as_str().context("invalid count file name")?;
                let count = contents(&shards[0].files, file)?.parse::<usize>()?;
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
        let mut corrections = HashSet::new();
        for (id, commit) in spec["merged_corrections"]
            .as_object()
            .context("missing merged corrections")?
        {
            ensure!(
                commit.as_str().is_some_and(is_commit),
                "expected a merged upstream commit for {id}"
            );
            ensure!(
                !ungraded.contains(id.as_str()),
                "overlapping exclusion for {id}"
            );
            corrections.insert(id.as_str());
        }
        let mut seen = HashSet::new();
        let mut proposal_count = 0;
        for shard in shards {
            proposal_count += p.record(shard, &mut seen, &mut ungraded, &mut corrections)?;
        }
        ensure!(
            p.required.total > 0
                && ungraded.is_empty()
                && corrections.is_empty()
                && seen.len() == number(spec, "count")?
                && p.staging.total == number(spec, "staging")?
                && proposal_count == number(spec, "proposals")?,
            "case inventory does not match the catalog"
        );
        Ok(p)
    }

    /// Count proposals across the full inventory, including those reported under staging.
    fn record(
        &mut self,
        shard: &Shard,
        seen: &mut HashSet<String>,
        ungraded: &mut HashSet<&str>,
        corrections: &mut HashSet<&str>,
    ) -> Result<usize> {
        let results = contents(&shard.files, "results.tsv")?;
        let reviews = if shard.files.contains_key("exceptions.tsv") {
            contents(&shard.files, "exceptions.tsv")?
        } else {
            EXCEPTIONS.to_owned()
        };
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
        let before = seen.len();
        let mut strict = true;
        let mut proposal_count = 0;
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
            let proposal = matches!(kind, "PROPOSAL_PASS" | "PROPOSAL_FAIL");
            proposal_count += usize::from(proposal);
            // A stale declaration must fail grading, not hide the new outcome.
            let corrected = corrections.remove(id);
            if corrected {
                ensure!(
                    matches!(kind, "INVALID_TEST" | "FAIL" | "XPASS" | "ERROR"),
                    "unexpected verdict for corrected test {id}"
                );
            }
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
                &mut self.excluded
            } else if kind == "INVALID_TEST" {
                ensure!(corrected, "missing merged correction for {id}");
                &mut self.excluded
            } else {
                ensure!(
                    kind != "IMPLEMENTATION_DETAIL",
                    "unexpected exclusion for {id}"
                );
                // Test262 relaxes review requirements in staging, even for
                // standard features. Count these cases separately regardless
                // of proposal status. See Test262's CONTRIBUTING.md#staging.
                if self.label == "//tests/conformance:test262" && id.starts_with("staging/") {
                    &mut self.staging
                } else if proposal {
                    &mut self.proposals
                } else {
                    &mut self.required
                }
            };
            score.total += 1;
            let reason = match kind {
                "PASS" | "PROPOSAL_PASS" => {
                    ensure!(
                        outcome.is_none_or(|k| k == "pass"),
                        "outcome contradicts pass verdict for {id}"
                    );
                    score.passed += 1;
                    continue;
                }
                "IMPLEMENTATION_DETAIL" => {
                    score.passed += usize::from(outcome == Some("pass"));
                    outcome.unwrap_or_default()
                }
                "PROPOSAL_FAIL" => "",
                "EXCEPTION" | "CONFLICT" | "INVALID_TEST" => {
                    let (verdict, expected, reason) = notes
                        .remove(id)
                        .with_context(|| format!("missing exception for {id}"))?;
                    ensure!(
                        kind == verdict
                            && observed == expected
                            && outcome.is_none_or(|k| k == "mismatch"),
                        "exception does not match result for {id}"
                    );
                    reason
                }
                "FAIL" | "XFAIL" | "XPASS" | "ERROR" => {
                    strict = false;
                    // Only known host classifications may be published as reasons.
                    ensure!(
                        outcome.is_none_or(|value| matches!(
                            (kind, value),
                            ("XPASS", "pass")
                                | ("ERROR", "infrastructure")
                                | (
                                    "FAIL" | "XFAIL",
                                    "mismatch" | "unsupported" | "ambiguous" | "quota" | "timeout"
                                )
                        )),
                        "invalid outcome for {id}"
                    );
                    score.passed += usize::from(kind == "XPASS");
                    outcome.unwrap_or_default()
                }
                _ => bail!("unknown verdict {kind} for {id}"),
            };
            score.cases.push(Detail {
                id: id.to_owned(),
                verdict: kind.to_owned(),
                observation: observed.to_owned(),
                reason: reason.to_owned(),
            });
        }
        ensure!(seen.len() > before, "empty results.tsv");
        ensure!(
            strict == shard.passed,
            "shard grade disagrees with results.tsv"
        );
        ensure!(notes.is_empty(), "exception has no matching result");
        Ok(proposal_count)
    }

    fn misses(&self) -> impl Iterator<Item = &Detail> {
        self.required
            .cases
            .iter()
            .chain(&self.staging.cases)
            .chain(&self.proposals.cases)
            .filter(|case| case.verdict != "XPASS")
    }

    fn summary(&self) -> Value {
        json!({
            "title": self.title,
            "source": self.source,
            "strict": self.ok,
            "replays": self.replays,
            "required": self.required.summary(),
            "staging": self.staging.summary(),
            "proposals": self.proposals.summary(),
            "excluded": self.excluded.summary(),
        })
    }
}

#[derive(Default)]
struct Score {
    passed: usize,
    total: usize,
    cases: Vec<Detail>,
}

impl Score {
    fn summary(&self) -> Value {
        let mut cases = Vec::new();
        for case in &self.cases {
            let mut entry = json!({"id": case.id, "verdict": case.verdict});
            if !case.reason.is_empty() {
                entry["reason"] = json!(case.reason);
            }
            cases.push(entry);
        }
        json!({"passed": self.passed, "total": self.total, "cases": cases})
    }
}

struct Detail {
    id: String,
    verdict: String,
    observation: String,
    reason: String,
}

/// A build action has the complete set of declared inputs, not test events
/// or cache statistics. Only the revision and build time belong in the site.
pub fn aggregate(
    catalog: &str,
    stable: &str,
    volatile: &str,
    directories: &[PathBuf],
) -> Result<Value> {
    let commit = status(stable, "STABLE_JILLCLIMB_COMMIT")?;
    if let Some(sha) = commit {
        ensure!(
            is_commit(sha),
            "expected a 40-character lowercase commit hash"
        );
    }
    let started = status(volatile, "BUILD_TIMESTAMP")?
        .context("missing build timestamp")?
        .parse::<u64>()?
        .checked_mul(1000)
        .context("invalid build timestamp")?;
    let mut inputs = directories.iter();
    let mut profiles = Vec::new();
    for spec in serde_json::from_str::<Vec<Value>>(catalog)? {
        let label = text(&spec, "label")?;
        let (_, target) = label.split_once(':').context("invalid test label")?;
        let mut shards = Vec::new();
        for index in 0..number(&spec, "shards")? {
            let expected = format!("{target}.{index}");
            let dir = inputs
                .next()
                .with_context(|| format!("missing {expected}"))?;
            ensure!(
                dir.file_name().and_then(|s| s.to_str()) == Some(expected.as_str()),
                "expected {expected}, got {}",
                dir.display()
            );
            let mut files = Files::new();
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                if let Some(name) = entry.file_name().to_str() {
                    files.insert(name.to_owned(), entry.path());
                }
            }
            let passed = match contents(&files, "grade")?.as_str() {
                "PASSED" | "PASSED\n" => true,
                "FAILED" | "FAILED\n" => false,
                _ => bail!("invalid grade for {expected}"),
            };
            shards.push(Shard { files, passed });
        }
        let profile = Profile::read(&spec, &shards).with_context(|| label.to_owned())?;
        // Keep failed tests available for local diagnosis, but never publish
        // infrastructure faults as conformance scores.
        for score in [
            &profile.required,
            &profile.staging,
            &profile.proposals,
            &profile.excluded,
        ] {
            ensure!(
                !score.cases.iter().any(|c| c.verdict == "ERROR"),
                "infrastructure failure in {label}"
            );
        }
        profiles.push(profile.summary());
    }
    ensure!(
        !profiles.is_empty() && inputs.next().is_none(),
        "suite inventory does not match the catalog"
    );
    Ok(json!({"commit":commit, "started":started, "profiles":profiles}))
}

fn is_commit(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn status<'a>(data: &'a str, key: &str) -> Result<Option<&'a str>> {
    let mut values = data.lines().filter_map(|line| {
        let (name, value) = line.split_once(' ')?;
        (name == key).then_some(value)
    });
    let value = values.next();
    ensure!(values.next().is_none(), "duplicate workspace status {key}");
    Ok(value)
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
