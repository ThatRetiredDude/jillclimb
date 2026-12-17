//! Supplemental profiles keep all IDs, expectations and verdicts in the test host.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::ops::Range;
use std::path::PathBuf;
use std::time::SystemTime;

use jillclimb_disputed_matches::DisputedMatches;
use jillclimb_exceptions::{Exceptions, finish_grade};
use jillclimb_profile_worker::{Failure, Supervisor, Worker};
use jillclimb_subject::{Error, Fault, Grants, Observed, Session, Subject};

pub use jillclimb_disputed_matches::Dispute;
pub use jillclimb_sha256::Sha256;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Every outcome carries the observation and any reason for withholding credit.
/// Host errors invalidate a run even when the case is a known failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Pass(String),
    Mismatch(String),
    Unsupported(String),
    Ambiguous(String),
    Quota(String),
    Timeout(String),
    Infrastructure(String),
}

impl Outcome {
    /// Compare an actual primitive with an independent expected value.
    /// An opaque object handle or symbol tag cannot establish identity.
    pub fn compare(actual: std::result::Result<Observed, Error>, expected: &Observed) -> Self {
        let actual = match actual {
            Ok(actual) => actual,
            Err(error) => return error.into(),
        };
        let detail = match &actual {
            Observed::Number(n) => format!("Number(0x{:016x})", n.to_bits()),
            Observed::String(units) => format!("String({})", text(units)),
            _ => format!("{actual:?}"),
        };
        let equal = match expected {
            Observed::Undefined => matches!(actual, Observed::Undefined),
            Observed::Null => matches!(actual, Observed::Null),
            Observed::Boolean(b) => matches!(&actual, Observed::Boolean(a) if a == b),
            Observed::Number(b) => matches!(actual, Observed::Number(a)
                if a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())),
            Observed::String(b) => matches!(&actual, Observed::String(a) if a == b),
            Observed::BigInt { negative, words } => matches!(&actual,
                Observed::BigInt { negative: sign, words: limbs }
                if sign == negative && limbs == words),
            Observed::Object(_) | Observed::Symbol => return Self::Ambiguous(detail),
        };
        if equal {
            Self::Pass(detail)
        } else {
            Self::Mismatch(detail)
        }
    }

    /// Preserve partial output or other evidence when an operation failed.
    pub fn with_detail(mut self, detail: &str) -> Self {
        let (_, current) = self.parts();
        current.push('\n');
        current.push_str(detail);
        self
    }

    fn require_detail(&mut self) {
        if self.parts().1.trim().is_empty() {
            *self = Self::Infrastructure(format!("missing observation ({self:?})"));
        }
    }

    // An interrupted session cannot establish a pass or a reviewed
    // exception. Keep the original comparison in the failure detail.
    fn withhold_batch(&mut self, failure: &Self, complete: bool) {
        let compared = matches!(self, Self::Pass(_) | Self::Mismatch(_));
        if complete && (compared || matches!(failure, Self::Infrastructure(_))) {
            *self = failure
                .clone()
                .with_detail(&format!("batch final check\nraw {self:?}"));
        } else if compared {
            *self = Self::Ambiguous(format!("later call failed with {failure:?}\nraw {self:?}"));
        } else {
            self.parts()
                .1
                .push_str(&format!("\nbatch failure {failure:?}"));
        }
    }

    fn retires_worker(&self) -> bool {
        matches!(self, Self::Timeout(_) | Self::Infrastructure(_))
    }

    fn from_parts(kind: &str, detail: String) -> io::Result<Self> {
        Ok(match kind {
            "pass" => Self::Pass(detail),
            "mismatch" => Self::Mismatch(detail),
            "unsupported" => Self::Unsupported(detail),
            "ambiguous" => Self::Ambiguous(detail),
            "quota" => Self::Quota(detail),
            "timeout" => Self::Timeout(detail),
            "infrastructure" => Self::Infrastructure(detail),
            _ => return Err(io::Error::other("unknown supplemental worker outcome")),
        })
    }

    fn parts(&mut self) -> (&'static str, &mut String) {
        match self {
            Self::Pass(s) => ("pass", s),
            Self::Mismatch(s) => ("mismatch", s),
            Self::Unsupported(s) => ("unsupported", s),
            Self::Ambiguous(s) => ("ambiguous", s),
            Self::Quota(s) => ("quota", s),
            Self::Timeout(s) => ("timeout", s),
            Self::Infrastructure(s) => ("infrastructure", s),
        }
    }
}

impl From<Error> for Outcome {
    fn from(error: Error) -> Self {
        let detail = format!("{error:?}");
        match error {
            Error::Syntax(_) | Error::Link(_) | Error::Throw(_, _) | Error::Assertion => {
                Self::Mismatch(detail)
            }
            Error::Unsupported | Error::Denied(_) => Self::Unsupported(detail),
            Error::PendingModule
            | Error::ModuleRejection(_)
            | Error::UnhandledRejection
            | Error::ReadyJob => Self::Ambiguous(detail),
            Error::Fault(Fault::Overflow) => {
                Self::Unsupported(format!("{detail}: representation bound exceeded"))
            }
            Error::Quota(_) | Error::OutputLimit => Self::Quota(detail),
            Error::Timeout => Self::Timeout(detail),
            Error::Fault(_) | Error::Setup(_) => Self::Infrastructure(detail),
        }
    }
}

enum Expectation {
    Pass,
    Fail,
    ImplementationDetail,
}

struct Inventory {
    strict: bool,
    expectations: Vec<Expectation>,
    disputed: DisputedMatches,
    exceptions: Exceptions,
    assigned: Range<usize>,
}

impl Inventory {
    fn start<T>(cases: &[(String, T)], disputes: &[Dispute]) -> Result<Self> {
        let suite = env::var("SUITE")?;
        let count = number("CASE_COUNT")?;
        let digest = env::var("CASE_DIGEST")?;
        let strict = strict()?;
        let assigned = shard(count)?;
        if cases.len() != count {
            return Err(format!("inventory has {} cases, expected {count}", cases.len()).into());
        }
        let baseline = fs::read_to_string(env::var("BASELINE")?)?;
        let details = fs::read_to_string(env::var("IMPLEMENTATION_DETAILS")?)?;
        let disputed = DisputedMatches::new(disputes)?;
        let exceptions = Exceptions::load()?;
        let expectations = validate(cases, &digest, &baseline, &details, &disputed, &exceptions)?;
        if !is_worker() {
            println!("{suite} count={count} digest={digest} ordinals={assigned:?} strict={strict}");
        }
        Ok(Self {
            strict,
            expectations,
            disputed,
            exceptions,
            assigned,
        })
    }
}

struct Report {
    file: BufWriter<File>,
    inventory: Inventory,
    next: usize,
    passes: usize,
    failures: usize,
    excepted: usize,
    ungraded: usize,
    unexpected_passes: usize,
    unexpected_failures: usize,
    errors: usize,
    outcomes: BTreeMap<&'static str, usize>,
}

impl Report {
    fn start(inventory: Inventory) -> Result<Self> {
        let mut file = BufWriter::new(File::create_new(
            PathBuf::from(env::var("TEST_UNDECLARED_OUTPUTS_DIR")?).join("results.tsv"),
        )?);
        writeln!(file, "ordinal\tcase\tverdict\toutcome\tobservation")?;
        Ok(Self {
            file,
            next: inventory.assigned.start,
            inventory,
            passes: 0,
            failures: 0,
            excepted: 0,
            ungraded: 0,
            unexpected_passes: 0,
            unexpected_failures: 0,
            errors: 0,
            outcomes: BTreeMap::new(),
        })
    }

    fn record(&mut self, id: &str, mut result: Outcome) -> Result<()> {
        let index = self.next;
        if !self.inventory.assigned.contains(&index) {
            return Err("extra result".into());
        }
        result.require_detail();
        let passed = matches!(result, Outcome::Pass(_));
        if self
            .inventory
            .disputed
            .withhold(id, passed, result.parts().1)?
            && let Outcome::Pass(detail) = &mut result
        {
            result = Outcome::Ambiguous(std::mem::take(detail));
        }
        let expectation = &self.inventory.expectations[index];
        let expected_failure = matches!(expectation, Expectation::Fail);
        let declared = self.inventory.exceptions.contains(id);
        let (verdict, count) = match &result {
            // Only completed comparisons are informational. Missing support,
            // interrupted work and host faults must still fail the run.
            Outcome::Pass(_) | Outcome::Mismatch(_)
                if matches!(expectation, Expectation::ImplementationDetail) =>
            {
                ("IMPLEMENTATION_DETAIL", &mut self.ungraded)
            }
            Outcome::Pass(_) if expected_failure || declared => {
                ("XPASS", &mut self.unexpected_passes)
            }
            Outcome::Pass(_) => ("PASS", &mut self.passes),
            Outcome::Infrastructure(_) => ("ERROR", &mut self.errors),
            // Match the exact escaped observation printed in results.tsv.
            // Unsupported, incomplete and interrupted work is ineligible.
            Outcome::Mismatch(detail) if declared => {
                match self
                    .inventory
                    .exceptions
                    .mismatch(id, &format!("{detail:?}"))
                {
                    Some(verdict) => (verdict, &mut self.excepted),
                    None => ("FAIL", &mut self.unexpected_failures),
                }
            }
            Outcome::Mismatch(_)
            | Outcome::Unsupported(_)
            | Outcome::Ambiguous(_)
            | Outcome::Quota(_)
            | Outcome::Timeout(_) => {
                if expected_failure {
                    ("XFAIL", &mut self.failures)
                } else {
                    ("FAIL", &mut self.unexpected_failures)
                }
            }
        };
        let (kind, detail) = result.parts();
        writeln!(self.file, "{index}\t{id}\t{verdict}\t{kind}\t{detail:?}")?;
        *count += 1;
        *self.outcomes.entry(kind).or_default() += 1;
        self.next += 1;
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        self.file.flush()?;
        self.inventory.exceptions.report()?;
        println!(
            "PASS={} XPASS={} XFAIL={} FAIL={} ERROR={} IMPLEMENTATION_DETAIL={} outcomes={:?}",
            self.passes,
            self.unexpected_passes,
            self.failures,
            self.unexpected_failures,
            self.errors,
            self.ungraded,
            self.outcomes,
        );
        let recorded = self.passes
            + self.failures
            + self.excepted
            + self.ungraded
            + self.unexpected_passes
            + self.unexpected_failures
            + self.errors;
        if self.next != self.inventory.assigned.end
            || recorded != self.inventory.assigned.len()
            || self.errors != 0
        {
            return Err("missing or invalid observations".into());
        }
        let failure = if self.unexpected_passes != 0 || self.unexpected_failures != 0 {
            Some("observations differ from suite expectations")
        } else if self.inventory.strict && self.failures != 0 {
            Some("known failures remain")
        } else {
            None
        };
        finish_grade(self.inventory.strict, failure)
    }
}

/// Path to this profile's upstream data, as declared by Bazel.
pub fn upstream() -> Result<PathBuf> {
    let path = PathBuf::from(env::var("UPSTREAM")?);
    if !path.is_file() {
        return Err("missing upstream manifest".into());
    }
    Ok(path
        .parent()
        .ok_or("missing upstream source root")?
        .to_owned())
}

/// Preserve exact code units, including unpaired surrogates.
pub fn text(units: &[u16]) -> String {
    match String::from_utf16(units) {
        Ok(value) => format!("{value:?}"),
        Err(_) => format!("{units:?}"),
    }
}

/// Validate the entire inventory before evaluating even the first case.
pub fn run<T>(cases: Vec<(String, T)>, evaluate: impl FnMut(T) -> Outcome) -> Result<()> {
    run_with_disputes(cases, &[], evaluate)
}

/// Withhold credit only after observing a match for a disputed expectation.
pub fn run_with_disputes<T>(
    cases: Vec<(String, T)>,
    disputes: &[Dispute],
    mut evaluate: impl FnMut(T) -> Outcome,
) -> Result<()> {
    run_units(
        cases,
        disputes,
        |_| 1,
        |inputs| inputs.into_iter().map(&mut evaluate).collect(),
    )
}

/// Evaluate independent vectors that share one pure guest function. Save
/// each reply before advancing. After a failed invocation, retire the
/// session and start with the first row that has never been attempted.
pub fn call_batch<T, F>(
    subject: &Subject,
    rows: &[T],
    prepare: impl Fn(&Session<'_>) -> std::result::Result<F, Error>,
    mut call: impl FnMut(&Session<'_>, &F, &T) -> std::result::Result<Outcome, Error>,
) -> Vec<Outcome> {
    let mut replies = Vec::with_capacity(rows.len());
    while replies.len() < rows.len() {
        let first = replies.len();
        let mut prepared = false;
        let run = subject.run(Grants::default(), |session| {
            let function = prepare(session)?;
            prepared = true;
            for row in &rows[first..] {
                let mut reply = call(session, &function, row)?;
                reply.require_detail();
                replies.push(reply);
            }
            Ok(())
        });
        // A guest throw still passes through the final rejection/job scan.
        let settled = matches!(run.result, Err(Error::Throw(..))) && run.withheld().is_none();
        let withheld = run
            .withheld()
            .and_then(|result| result.as_ref().err())
            .map(|error| format!("withheld {error:?}"));
        let Err(error) = run.result else { break };
        let mut failure = Outcome::from(error);
        if let Some(detail) = withheld {
            failure = failure.with_detail(&detail);
        }
        if !prepared {
            // No case ran. A guest throw during setup cannot give every
            // remaining row an independently observed mismatch.
            if let Outcome::Mismatch(detail) = failure {
                failure = Outcome::Ambiguous(detail);
            }
            replies.resize(rows.len(), failure.with_detail("shared batch setup failed"));
            break;
        }

        let complete = replies.len() == rows.len();
        if !settled {
            for reply in &mut replies[first..] {
                reply.withhold_batch(&failure, complete);
            }
        }
        if !complete {
            // The first missing reply is the actual interrupted call.
            replies.push(failure);
        }
    }
    replies
}

/// Run bounded batches in order. No member of a batch with an incorrect
/// outcome count receives credit. Retain evidence and continue other batches.
pub fn run_batches<T>(
    cases: Vec<(String, T)>,
    batch_size: usize,
    mut evaluate: impl FnMut(&[T]) -> Vec<Outcome>,
) -> Result<()> {
    if batch_size == 0 {
        return Err("zero batch size".into());
    }
    run_units(
        cases,
        &[],
        |rest| rest.len().min(batch_size),
        |inputs| evaluate(&inputs),
    )
}

/// One original script can contain several individually named observations.
/// A worker interruption affects all of them. Resume at the next script.
pub fn run_grouped<T>(
    cases: Vec<(String, T)>,
    same: impl Fn(&T, &T) -> bool,
    mut evaluate: impl FnMut(&[T]) -> Vec<Outcome>,
) -> Result<()> {
    if number("CASE_SHARDS")? != 1 {
        return Err("cannot split grouped scripts across shards".into());
    }
    run_units(
        cases,
        &[],
        |rest| {
            rest.chunk_by(|a, b| same(&a.1, &b.1))
                .next()
                .map_or(0, <[_]>::len)
        },
        |inputs| evaluate(&inputs),
    )
}

/// Unscored guest replays belong in the protected worker. Inventory and
/// verdict files have one publisher even when a worker has to restart.
pub fn is_worker() -> bool {
    Worker::active()
}

fn run_units<T>(
    cases: Vec<(String, T)>,
    disputes: &[Dispute],
    width: impl Fn(&[(String, T)]) -> usize,
    evaluate: impl FnMut(Vec<T>) -> Vec<Outcome>,
) -> Result<()> {
    let inventory = Inventory::start(&cases, disputes)?;
    let assigned = inventory.assigned.clone();
    let mut groups = Vec::new();
    let mut first = assigned.start;
    while first < assigned.end {
        let count = width(&cases[first..assigned.end]);
        if count == 0 || count > assigned.end - first {
            return Err("invalid supplemental group size".into());
        }
        groups.push(first..first + count);
        first += count;
    }
    if is_worker() {
        let worker = Worker::connect(assigned)?;
        drop(inventory);
        return serve(worker, cases, &groups, evaluate);
    }
    // Release guest inputs. Only the worker needs them after validation.
    let ids: Vec<_> = cases.into_iter().map(|(id, _)| id).collect();
    let mut report = Report::start(inventory)?;
    let mut supervisor = Supervisor::new(Supervisor::TIMEOUT).map_err(|error| error.to_string());
    for range in groups {
        let last = range.end == assigned.end;
        let group = &ids[range.clone()];
        let results = request(&mut supervisor, range.start, group, last);
        for (id, result) in group.iter().zip(results) {
            report.record(id, result)?;
        }
    }
    report.finish()
}

fn serve<T>(
    mut worker: Worker,
    cases: Vec<(String, T)>,
    groups: &[Range<usize>],
    mut evaluate: impl FnMut(Vec<T>) -> Vec<Outcome>,
) -> Result<()> {
    let resume = groups
        .binary_search_by_key(&worker.first(), |range| range.start)
        .map_err(|_| "worker restart inside an indivisible group")?;
    let mut pending = cases.into_iter().skip(worker.first());
    for range in &groups[resume..] {
        worker.begin(range.start, range.len())?;
        let (ids, inputs): (Vec<_>, Vec<_>) = pending.by_ref().take(range.len()).unzip();
        let mut outcomes = evaluate(inputs);
        if outcomes.len() != ids.len() {
            let reason = format!(
                "batch {} had {} results for {} inputs",
                range.start,
                outcomes.len(),
                ids.len()
            );
            eprintln!("{reason}: {outcomes:?}");
            outcomes = vec![Outcome::Infrastructure(reason); ids.len()];
        }
        let retire = outcomes.iter().any(Outcome::retires_worker);
        for (id, mut result) in ids.into_iter().zip(outcomes) {
            let (kind, detail) = result.parts();
            worker.reply(&id, kind, detail)?;
        }
        worker.finish_group()?;
        if retire {
            break;
        }
    }
    Ok(())
}

fn request(
    supervisor: &mut std::result::Result<Supervisor, String>,
    first: usize,
    ids: &[String],
    last: bool,
) -> Vec<Outcome> {
    let peer = match supervisor {
        Ok(peer) => peer,
        Err(detail) => return vec![Outcome::Infrastructure(detail.clone()); ids.len()],
    };
    let mut results = Vec::with_capacity(ids.len());
    let reply = peer.request(first, ids, last, |kind, detail| {
        let result = Outcome::from_parts(kind, detail)?;
        let retire = result.retires_worker();
        results.push(result);
        Ok(retire)
    });
    let failure = match reply {
        Ok(()) => return results,
        Err(Failure::Setup(error)) => {
            let detail = format!("supervisor unavailable: {error}");
            *supervisor = Err(detail.clone());
            Outcome::Infrastructure(detail)
        }
        Err(Failure::Timeout(status)) => Outcome::Timeout(format!("external watchdog: {status}")),
        Err(Failure::Interrupted { status, error }) => {
            Outcome::Infrastructure(format!("worker interrupted: {status}: {error}"))
        }
    };
    for result in &mut results {
        if matches!(result, Outcome::Infrastructure(_)) {
            result.parts().1.push_str(&format!("\n{failure:?}"));
        } else {
            *result = failure.clone().with_detail(&format!("raw {result:?}"));
        }
    }
    results.resize(ids.len(), failure);
    results
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id != "*"
        && !id.starts_with('!')
        && !id
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
}

fn validate<T>(
    cases: &[(String, T)],
    digest: &str,
    baseline: &str,
    implementation_details: &str,
    disputed: &DisputedMatches,
    declared: &Exceptions,
) -> Result<Vec<Expectation>> {
    if !baseline.is_empty() && !baseline.ends_with('\n') {
        return Err("unterminated baseline entry".into());
    }
    // Legacy baselines invert the list with a leading * and mark passes as !id.
    let default_failure = baseline.starts_with("*\n");
    let mut exceptions = BTreeSet::new();
    for line in baseline
        .split_terminator('\n')
        .skip(usize::from(default_failure))
    {
        let id = if default_failure {
            line.strip_prefix('!').ok_or("expected !id after *")?
        } else {
            line
        };
        if !valid_id(id) || !exceptions.insert(id) {
            return Err(format!("invalid or duplicate baseline entry {line:?}").into());
        }
    }
    let mut ungraded = BTreeSet::new();
    for id in implementation_details.lines() {
        if !valid_id(id) || !ungraded.insert(id) {
            return Err(format!("invalid or duplicate implementation detail {id:?}").into());
        }
    }
    let mut seen = BTreeSet::new();
    let mut hash = Sha256::new();
    let mut expected = Vec::with_capacity(cases.len());
    for (id, _) in cases {
        if !valid_id(id) || !seen.insert(id.as_str()) {
            return Err(format!("invalid or duplicate case {id:?}").into());
        }
        hash.update(id.as_bytes());
        hash.update(b"\n");
        let failure = default_failure != exceptions.remove(id.as_str());
        if declared.contains(id) && (failure || disputed.contains(id)) {
            return Err(format!("overlapping exception: {id}").into());
        }
        expected.push(if ungraded.remove(id.as_str()) {
            if failure || declared.contains(id) || disputed.contains(id) {
                return Err(format!("overlapping implementation detail: {id}").into());
            }
            Expectation::ImplementationDetail
        } else if failure {
            Expectation::Fail
        } else {
            Expectation::Pass
        });
    }
    if let Some(id) = ungraded.first() {
        return Err(format!("unknown implementation detail {id:?}").into());
    }
    if let Some(id) = exceptions.first() {
        return Err(format!("unknown case in baseline {id:?}").into());
    }
    disputed.validate(|id| seen.contains(id))?;
    declared.validate(|id| seen.contains(id))?;
    let actual = hash.finish();
    if actual != digest {
        return Err(format!("inventory digest {actual} differs from {digest}").into());
    }
    Ok(expected)
}

fn strict() -> Result<bool> {
    let target = match env::var("ADDITIONAL_STRICT")?.as_str() {
        "0" => false,
        "1" => true,
        _ => return Err("set ADDITIONAL_STRICT to 0 or 1".into()),
    };
    match env::var("JILLCLIMB_STRICT") {
        Err(env::VarError::NotPresent) => Ok(target),
        Ok(mode) if mode == "1" => Ok(true),
        Ok(_) | Err(env::VarError::NotUnicode(_)) => {
            Err("unset JILLCLIMB_STRICT or set it to 1".into())
        }
    }
}

fn number(key: &str) -> Result<usize> {
    let s = env::var(key)?;
    let n: usize = s.parse()?;
    if n.to_string() != s {
        return Err(format!("invalid {key}").into());
    }
    Ok(n)
}

fn shard(count: usize) -> Result<Range<usize>> {
    let shards = number("CASE_SHARDS")?;
    if shards == 0 || shards > count {
        return Err("invalid profile shard count".into());
    }
    if shards == 1 {
        if env::var_os("TEST_TOTAL_SHARDS").is_some()
            || env::var_os("TEST_SHARD_INDEX").is_some()
            || env::var_os("TEST_SHARD_STATUS_FILE").is_some()
        {
            return Err("unexpected sharding".into());
        }
        return Ok(0..count);
    }
    let index = number("TEST_SHARD_INDEX")?;
    if index >= shards || number("TEST_TOTAL_SHARDS")? != shards {
        return Err("invalid Bazel shard configuration".into());
    }
    File::options()
        .append(true)
        .create(true)
        .open(env::var("TEST_SHARD_STATUS_FILE")?)?
        .set_modified(SystemTime::now())?;
    let width = count / shards;
    let longer = count % shards;
    let start = index * width + index.min(longer);
    Ok(start..start + width + usize::from(index < longer))
}
