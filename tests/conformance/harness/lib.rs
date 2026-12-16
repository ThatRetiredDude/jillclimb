//! Ordered suite accounting. Only case verdicts are eligible for XFAIL.
#![forbid(unsafe_code)]

use std::collections::{BTreeSet, VecDeque};
use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::SystemTime;

use jillclimb_case_worker::Worker;
use jillclimb_disputed_matches::DisputedMatches;
use jillclimb_exceptions::{Exceptions, finish_grade};
use jillclimb_worker_limits::Workers;

pub use jillclimb_disputed_matches::Dispute;

const WORKERS: usize = 4;

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub struct Suite {
    workers: Vec<Worker>,
    shard: Option<Shard>,
    report: BufWriter<File>,
    baseline: Baseline,
    disputed: DisputedMatches,
    exceptions: Exceptions,
    excepted: usize,
    eligible: bool,
    seen: BTreeSet<String>,
    proposals: Proposals,
    requests: Requests,
    interrupted: bool,
    unsupported: bool,
    passed: usize,
    xfailed: usize,
    xpassed: usize,
    failed: usize,
    unsupported_count: usize,
    timeouts: usize,
}

impl Suite {
    /// Start the binary from the test's declared Bazel runfiles.
    pub fn start() -> Result<Self> {
        Self::workers(1, None, &[])
    }

    fn workers(wanted: usize, shard: Option<Shard>, disputes: &[Dispute]) -> Result<Self> {
        let limits = Workers::new(wanted)?;
        let count = limits.count();
        let disputed = DisputedMatches::new(disputes)?;
        let baseline = Baseline::parse(&fs::read_to_string(env::var("BASELINE")?)?)?;
        let exceptions = Exceptions::load()?;
        let dir = env::var("TEST_UNDECLARED_OUTPUTS_DIR")?;
        let mut report = BufWriter::new(File::create(Path::new(&dir).join("results.tsv"))?);
        writeln!(report, "case\tverdict\tobservation")?;
        let mut workers = Vec::with_capacity(count);
        for lane in 0..count {
            let (first, stride) = match shard {
                Some(shard) => (1 + shard.index + shard.total * lane, shard.total * count),
                None => (1 + lane, count),
            };
            workers.push(Worker::start(first, stride, Worker::TIMEOUT, limits)?);
        }
        Ok(Self {
            workers,
            shard,
            report,
            baseline,
            disputed,
            exceptions,
            excepted: 0,
            eligible: true,
            seen: BTreeSet::new(),
            proposals: Proposals::default(),
            requests: Requests::None,
            interrupted: false,
            unsupported: false,
            passed: 0,
            xfailed: 0,
            xpassed: 0,
            failed: 0,
            unsupported_count: 0,
            timeouts: 0,
        })
    }

    /// A payload begins with the mode and decimal part lengths separated by
    /// spaces, then LF and the concatenated bytes. Expectations stay in the grader.
    pub fn request(&mut self, mode: &str, parts: &[&[u8]]) -> Result<String> {
        self.workers[0].send(mode, parts)?;
        self.receive(0, mode)
    }

    fn receive(&mut self, lane: usize, mode: &str) -> Result<String> {
        let reply = self.workers[lane].receive()?;
        // Keep the per-case verdict for diagnostics, but a later worker
        // cannot make a crashed or resource-starved run publishable.
        let interrupted = matches!(reply.as_str(), "crash" | "host-resource");
        self.interrupted |= interrupted;
        self.requests = if self.requests == Requests::TimedOut || reply == "timeout" {
            Requests::TimedOut
        } else if self.requests == Requests::Interrupted || interrupted {
            Requests::Interrupted
        } else {
            Requests::Complete
        };
        // A generic failure can stand for an incomplete or faulted
        // execution. A declaration cannot excuse such a reply.
        self.eligible &= reply != "failure";
        // The plain greeting has no language semantics, including for negatives.
        self.unsupported |=
            reply == "unsupported" || (reply == "hello world" && mode != "greeting");
        Ok(reply)
    }

    /// Record one case, including all requests needed to judge it.
    pub fn record(&mut self, id: &str, passed: bool, observation: &str) -> Result<()> {
        if self.requests == Requests::None || (self.unsupported && passed) {
            return Err(format!("missing or unsupported evaluation for {id}").into());
        }
        // A terminated worker or storage refusal cannot satisfy a negative
        // test. One failed request also vetoes a paired parser case.
        let passed = passed && self.requests == Requests::Complete;
        let expectation = self.expect(id)?;
        let withheld = self.disputed.withhold(id, passed, observation)?;
        let passed = passed && !withheld;
        let (verdict, count) = match (expectation, passed) {
            (Expectation::Exception, false)
                if self.requests == Requests::Complete
                    && self.eligible
                    && !self.unsupported
                    && !withheld =>
            {
                match self.exceptions.mismatch(id, observation) {
                    Some(verdict) => (verdict, &mut self.excepted),
                    None => ("FAIL", &mut self.failed),
                }
            }
            (Expectation::Pass, true) => ("PASS", &mut self.passed),
            (Expectation::Pass | Expectation::Exception, false) => ("FAIL", &mut self.failed),
            (Expectation::Fail, false) => ("XFAIL", &mut self.xfailed),
            (Expectation::Fail | Expectation::Exception, true) => ("XPASS", &mut self.xpassed),
            (Expectation::Proposal, true) => ("PROPOSAL_PASS", &mut self.proposals.passed),
            (Expectation::Proposal, false) if self.requests == Requests::Complete => {
                ("PROPOSAL_FAIL", &mut self.proposals.failed)
            }
            (Expectation::Proposal, false) => ("ERROR", &mut self.proposals.errors),
        };
        *count += 1;
        if matches!(verdict, "XPASS" | "FAIL" | "ERROR") && *count <= 10 {
            println!("{verdict} {id} ({observation})");
        }
        self.unsupported_count += usize::from(self.unsupported);
        self.timeouts += usize::from(self.requests == Requests::TimedOut);
        self.requests = Requests::None;
        self.unsupported = false;
        self.eligible = true;
        writeln!(self.report, "{id}\t{verdict}\t{observation}")?;
        Ok(())
    }

    // Every shard verifies the entire inventory, including the part of
    // the baseline consumed by its siblings. Only record emits verdicts.
    fn expect(&mut self, id: &str) -> Result<Expectation> {
        if !valid_id(id) || !self.seen.insert(id.to_owned()) {
            return Err(format!("invalid or duplicate case {id:?}").into());
        }
        if self.exceptions.contains(id) {
            if self.proposals.ids.contains(id)
                || self.disputed.contains(id)
                || self.baseline.expects_failure(id)
            {
                return Err(format!("overlapping exception: {id}").into());
            }
            Ok(Expectation::Exception)
        } else if self.proposals.ids.contains(id) {
            if self.baseline.exceptions.contains(id) {
                return Err(format!("proposal in required baseline: {id}").into());
            }
            Ok(Expectation::Proposal)
        } else if self.baseline.expects_failure(id) {
            Ok(Expectation::Fail)
        } else {
            Ok(Expectation::Pass)
        }
    }

    /// Require a clean shutdown, complete inventory and exact baseline match.
    pub fn finish(mut self) -> Result<()> {
        self.report.flush()?;
        for worker in self.workers {
            worker.finish()?;
        }
        if self.requests != Requests::None {
            return Err("unrecorded evaluation".into());
        }

        let name = env::var("SUITE")?;
        let count = self.seen.len();
        let digest = digest(&self.seen);
        let expected = env::var("CASE_COUNT")?.parse::<usize>()?;
        let recorded = self.passed
            + self.xfailed
            + self.excepted
            + self.xpassed
            + self.failed
            + self.proposals.passed
            + self.proposals.failed
            + self.proposals.errors;
        let (scope, assigned) = if let Some(Shard { index, total }) = self.shard {
            let assigned = expected / total + usize::from(index < expected % total);
            let scope = format!(
                "shard {index}/{total}, inventory={count} ({digest}), assigned={assigned} recorded={recorded}"
            );
            (scope, assigned)
        } else {
            (format!("{count} cases ({digest}),"), expected)
        };
        println!(
            "{name}: {scope} PASS={} XFAIL={} XPASS={} FAIL={} unsupported={}",
            self.passed, self.xfailed, self.xpassed, self.failed, self.unsupported_count,
        );
        if self.timeouts != 0 {
            println!("timeouts={}", self.timeouts);
        }
        if count == 0 || count != expected || digest != env::var("CASE_DIGEST")? {
            return Err("case inventory differs from BUILD.bazel".into());
        }
        if assigned == 0 || recorded != assigned {
            return Err("incomplete report for assigned cases".into());
        }
        if let Some(stale) = self.baseline.exceptions.first() {
            return Err(format!("unknown case in baseline: {stale}").into());
        }
        self.disputed.validate(|id| self.seen.contains(id))?;
        self.exceptions.validate(|id| self.seen.contains(id))?;
        self.exceptions.report()?;
        self.proposals.finish()?;
        let strict = match env::var("JILLCLIMB_STRICT") {
            Err(env::VarError::NotPresent) => false,
            Ok(value) if value == "1" => true,
            _ => return Err("unset JILLCLIMB_STRICT or set it to 1".into()),
        };
        let failure = if self.failed != 0 || self.xpassed != 0 {
            Some("results differ from suite expectations")
        } else if strict && self.xfailed != 0 {
            Some("known failures remain")
        } else {
            None
        };
        finish_grade(strict && !self.interrupted, failure)
    }
}

enum Expectation {
    Pass,
    Fail,
    Proposal,
    Exception,
}

/// Both kinds run in the same worker. The host alone assigns credit.
#[derive(Clone, Copy)]
pub enum Requirement {
    Required,
    Proposal,
}

#[derive(Default)]
struct Proposals {
    ids: BTreeSet<String>,
    passed: usize,
    failed: usize,
    errors: usize,
}

impl Proposals {
    /// Audit the whole subset even on shards with no proposal results.
    fn finish(&self) -> Result<()> {
        if self.ids.is_empty() && env::var_os("PROPOSAL_INVENTORY").is_none() {
            return Ok(());
        }
        let inventory = format!("{}:{}", self.ids.len(), digest(&self.ids));
        if inventory != env::var("PROPOSAL_INVENTORY")? {
            return Err("proposal inventory differs from BUILD.bazel".into());
        }
        println!(
            "proposals={inventory} PROPOSAL_PASS={} PROPOSAL_FAIL={} ERROR={}",
            self.passed, self.failed, self.errors,
        );
        if self.errors != 0 {
            return Err("incomplete proposal execution".into());
        }
        Ok(())
    }
}

/// A later request cannot make an interrupted case eligible for credit.
#[derive(Clone, Copy, PartialEq)]
enum Requests {
    None,
    Complete,
    Interrupted,
    TimedOut,
}

/// Each Test262 or Promises/A+ case expects a single request and an exact reply.
/// Keep one request outstanding per interpreter. Only the oldest may
/// enter the report, irrespective of when the other workers finish.
pub struct Ordered {
    suite: Suite,
    pending: VecDeque<Pending>,
    submitted: usize,
    unsupported_matches: Option<BufWriter<File>>,
    rejected: usize,
}

impl Ordered {
    pub fn start() -> Result<Self> {
        Self::workers(None, &[])
    }

    /// Fail closed if Bazel omits or alters the fixed shard configuration.
    /// Every action audits all IDs. Global ordinals select the action and lane.
    pub fn sharded(total: u8) -> Result<Self> {
        Self::sharded_with_disputes(total, &[])
    }

    /// Disputes apply at any phase, after runtime prerequisites are checked.
    pub fn sharded_with_disputes(total: u8, disputes: &[Dispute]) -> Result<Self> {
        Self::workers(Some(Shard::required(usize::from(total))?), disputes)
    }

    fn workers(shard: Option<Shard>, disputes: &[Dispute]) -> Result<Self> {
        let unsupported_matches = if shard.is_some() {
            let dir = env::var("TEST_UNDECLARED_OUTPUTS_DIR")?;
            let path = Path::new(&dir).join("unsupported_matches.tsv");
            let mut report = BufWriter::new(File::create(path)?);
            writeln!(report, "case\tobservation\tmissing")?;
            Some(report)
        } else {
            None
        };
        Ok(Self {
            suite: Suite::workers(WORKERS, shard, disputes)?,
            pending: VecDeque::new(),
            submitted: 0,
            unsupported_matches,
            rejected: 0,
        })
    }

    pub fn submit(
        &mut self,
        mode: &'static str,
        parts: &[&[u8]],
        id: String,
        expected: &str,
    ) -> Result<()> {
        self.submit_checked(mode, parts, id, expected, None, Requirement::Required)
    }

    /// Keep prerequisites and expectations in this host. Every assigned
    /// request reaches the interpreter without either field.
    pub fn submit_checked(
        &mut self,
        mode: &'static str,
        parts: &[&[u8]],
        id: String,
        expected: &str,
        missing: Option<&str>,
        requirement: Requirement,
    ) -> Result<()> {
        if let Requirement::Proposal = requirement {
            self.suite.proposals.ids.insert(id.clone());
        }
        if let Some(names) = missing
            && (!valid_id(names) || self.unsupported_matches.is_none())
        {
            return Err("invalid unsupported-match evidence".into());
        }
        let ordinal = self.submitted;
        self.submitted = ordinal.checked_add(1).ok_or("request ordinal overflow")?;
        if let Some(shard) = self.suite.shard
            && ordinal % shard.total != shard.index
        {
            self.suite.expect(&id)?;
            return Ok(());
        }
        let lane = if self.pending.len() == self.suite.workers.len() {
            self.record_first()?
        } else {
            self.pending.len()
        };
        self.suite.workers[lane].send(mode, parts)?;
        self.pending.push_back(Pending {
            lane,
            mode,
            id,
            expected: expected.to_owned(),
            missing: missing.map(str::to_owned),
        });
        Ok(())
    }

    fn record_first(&mut self) -> Result<usize> {
        let case = self.pending.pop_front().ok_or("no pending request")?;
        let result = self
            .suite
            .receive(case.lane, case.mode)
            .map_err(|error| format!("{}: {error}", case.id))?;
        let mut passed = result == case.expected;
        if passed
            && (result == "ok" || result.starts_with("ok ") || result.starts_with("throw "))
            && let Some(missing) = &case.missing
        {
            // Retain both the raw runtime reply and its reason for zero
            // credit. Syntax and link errors precede runtime prerequisites.
            let report = self
                .unsupported_matches
                .as_mut()
                .ok_or("missing unsupported-match ledger")?;
            writeln!(report, "{}\t{result}\t{missing}", case.id)?;
            self.rejected += 1;
            // Only a normal completion with the exact independent veto
            // can match a reviewed prerequisite exception. A throw may
            // have come from the missing operation itself.
            if result == "ok" {
                self.suite.unsupported_count += 1;
                let observation = format!("ok missing {missing}");
                self.suite.record(&case.id, false, &observation)?;
                return Ok(case.lane);
            }
            self.suite.unsupported = true;
            passed = false;
        }
        self.suite.eligible &= case.missing.is_none();
        self.suite.record(&case.id, passed, &result)?;
        Ok(case.lane)
    }

    pub fn finish(mut self) -> Result<()> {
        while !self.pending.is_empty() {
            self.record_first()?;
        }
        if let Some(mut report) = self.unsupported_matches {
            report.flush()?;
            println!("unsupported matches={}", self.rejected);
        }
        self.suite.finish()
    }
}

#[derive(Clone, Copy)]
struct Shard {
    index: usize,
    total: usize,
}

impl Shard {
    fn required(total: usize) -> Result<Self> {
        let declared = env::var("TEST_TOTAL_SHARDS")?;
        let label = env::var("TEST_SHARD_INDEX")?;
        let index: usize = label.parse()?;
        if declared != total.to_string() || index >= total || label != index.to_string() {
            return Err("invalid Bazel shard configuration".into());
        }
        // Bazel requires a status file to acknowledge sharding support.
        File::options()
            .create(true)
            .append(true)
            .open(env::var_os("TEST_SHARD_STATUS_FILE").ok_or("missing shard status path")?)?
            .set_modified(SystemTime::now())?;
        Ok(Self { index, total })
    }
}

struct Pending {
    lane: usize,
    mode: &'static str,
    id: String,
    expected: String,
    missing: Option<String>,
}

struct Baseline {
    default_failure: bool,
    exceptions: BTreeSet<String>,
}

impl Baseline {
    fn parse(list: &str) -> Result<Self> {
        let mut lines = list.lines().peekable();
        let default_failure = lines.next_if_eq(&"*").is_some();
        let mut exceptions = BTreeSet::new();
        for entry in lines {
            let id = if default_failure {
                entry.strip_prefix('!').ok_or("expected !id after *")?
            } else {
                entry
            };
            if !valid_id(id) || !exceptions.insert(id.to_owned()) {
                return Err(format!("invalid or duplicate baseline entry {entry:?}").into());
            }
        }
        Ok(Self {
            default_failure,
            exceptions,
        })
    }

    fn expects_failure(&mut self, id: &str) -> bool {
        self.default_failure != self.exceptions.remove(id)
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id != "*" && !id.starts_with('!') && !id.chars().any(char::is_control)
}

// FNV-1a over sorted, LF-terminated IDs detects accidental inventory changes.
// Bazel separately verifies the SHA-256 of the upstream bytes.
fn digest(ids: &BTreeSet<String>) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for id in ids {
        for byte in id.bytes().chain(std::iter::once(b'\n')) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{hash:016x}")
}
