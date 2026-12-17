//! Reviewed exceptions and final grades shared by the conformance harnesses.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// The supervisor checks eligibility and matches completed observations.
/// Nothing in this table skips guest execution.
pub struct Exceptions(BTreeMap<String, Entry>);

impl Exceptions {
    pub fn load() -> Result<Self> {
        let table = fs::read_to_string(env::var("SUITE_EXCEPTIONS")?)?;
        let approved = env::var("MERGED_CORRECTIONS").unwrap_or_default();
        let mut corrections: BTreeSet<_> = approved.lines().collect();
        let mut cases = BTreeMap::new();
        for row in table.split_terminator('\n') {
            let mut fields = row.split('\t');
            let (Some(id), Some(kind), Some(observation), Some(reason), None) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                return Err(format!("invalid exception row {row:?}").into());
            };
            if id == "*"
                || id.starts_with('!')
                || [id, observation, reason].iter().any(|s| {
                    s.trim().is_empty()
                        || s.chars()
                            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
                })
            {
                return Err(format!("invalid exception for {id:?}").into());
            }
            let verdict = match kind {
                "CONFLICT" => "CONFLICT",
                "EXCEPTION" => "EXCEPTION",
                "INVALID_TEST" if corrections.remove(id) => "INVALID_TEST",
                "INVALID_TEST" => return Err(format!("missing merged correction for {id}").into()),
                _ => return Err(format!("unknown exception kind {kind:?}").into()),
            };
            let entry = Entry {
                verdict,
                observation: observation.to_owned(),
                reason: reason.to_owned(),
                matched: false,
            };
            if cases.insert(id.to_owned(), entry).is_some() {
                return Err(format!("duplicate exception {id:?}").into());
            }
        }
        if let Some(id) = corrections.first() {
            return Err(format!("unused merged correction for {id}").into());
        }
        Ok(Self(cases))
    }

    pub fn contains(&self, id: &str) -> bool {
        self.0.contains_key(id)
    }

    /// Each shard checks the full inventory, even for unassigned IDs.
    pub fn validate(&self, contains: impl Fn(&str) -> bool) -> Result<()> {
        for id in self.0.keys() {
            if !contains(id) {
                return Err(format!("unknown exception {id:?}").into());
            }
        }
        Ok(())
    }

    pub fn mismatch(&mut self, id: &str, observation: &str) -> Option<&'static str> {
        let entry = self.0.get_mut(id)?;
        if entry.observation != observation {
            return None;
        }
        entry.matched = true;
        Some(entry.verdict)
    }

    /// Record only matches owned by this shard. The raw report already
    /// counts each case once and retains the actual observation.
    pub fn report(&self) -> Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        let dir = env::var("TEST_UNDECLARED_OUTPUTS_DIR")?;
        let mut file = BufWriter::new(File::create(Path::new(&dir).join("exceptions.tsv"))?);
        writeln!(file, "case\tverdict\tobservation\treason")?;
        let mut counts = BTreeMap::new();
        for (id, entry) in &self.0 {
            if entry.matched {
                writeln!(
                    file,
                    "{id}\t{}\t{}\t{}",
                    entry.verdict, entry.observation, entry.reason
                )?;
                *counts.entry(entry.verdict).or_insert(0usize) += 1;
            }
        }
        file.flush()?;
        for (verdict, count) in counts {
            println!("{verdict}={count} (excluded from PASS)");
        }
        Ok(())
    }
}

struct Entry {
    verdict: &'static str,
    observation: String,
    reason: String,
    matched: bool,
}

/// A report action needs the grade as data. Never let a test environment
/// override turn a failing Bazel test into a successful one.
pub fn finish_grade(complete_and_strict: bool, failure: Option<&str>) -> Result<()> {
    if env::var_os("TEST_TARGET").is_none()
        && let Some(path) = env::var_os("JILLCLIMB_REPORT_GRADE")
    {
        if !complete_and_strict || !Path::new(&path).is_absolute() {
            return Err("report grade requires a complete strict run and an absolute path".into());
        }
        let grade = if failure.is_some() {
            b"FAILED"
        } else {
            b"PASSED"
        };
        File::create_new(path)?.write_all(grade)?;
    } else if let Some(message) = failure {
        return Err(message.into());
    }
    Ok(())
}
