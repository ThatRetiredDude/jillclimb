//! Isolated negative controls for the supplemental test host.
#![forbid(unsafe_code)]

use std::env;
use std::io::Read;
use std::time::Duration;

use jillclimb_observations::{Dispute, Outcome, Result, run, run_batches, run_with_disputes};
use jillclimb_profile_worker::{Failure, Supervisor, Worker};
use jillclimb_subject::{Error, Observed, Subject};

fn main() -> Result<()> {
    let subject = Subject::new()?;
    let mode = env::var("PROBE")?;
    if mode == "watchdog" {
        return watchdog();
    }
    if matches!(mode.as_str(), "startup-eof" | "exit-before-ready") && Worker::active() {
        return Err("worker initialization failed".into());
    }
    if mode == "startup-eof" {
        let mut supervisor = Supervisor::new(Duration::from_secs(5))?;
        let failure = supervisor
            .request(0, &["a".into()], true, |_, _| panic!("unexpected reply"))
            .unwrap_err();
        assert!(
            matches!(&failure, Failure::Setup(err) if err.kind() == std::io::ErrorKind::UnexpectedEof),
            "{failure:?}"
        );
        return Ok(());
    }
    if mode.starts_with("wire-") && Worker::active() {
        return malformed_peer(&mode);
    }
    let mut cases = vec![
        ("a".into(), include_str!("peer_cases/main.raw.js")),
        ("b".into(), include_str!("peer_cases/main_2.raw.js")),
        ("c".into(), include_str!("peer_cases/main_3.raw.js")),
    ];
    match mode.as_str() {
        "duplicate" => cases[1].0 = "a".into(),
        "invalid" => cases[2].0 = "c\td".into(),
        "reorder" => cases.rotate_left(1),
        _ => {}
    }
    let check = |source: &str| {
        println!("evaluating {source}");
        println!("worker {}", std::process::id());
        let result = Outcome::compare(subject.script(source), &Observed::Boolean(true));
        if matches!(result, Outcome::Mismatch(_)) {
            match mode.as_str() {
                "exit-single" | "exit-batch" | "exit-group" => std::process::exit(91),
                "reported-timeout" => Error::Timeout.into(),
                "reported-refusal" => {
                    let cause = Vec::<u32>::new().try_reserve_exact(usize::MAX).unwrap_err();
                    Outcome::from(Error::Fault(jillclimb_subject::Fault::Host(cause)))
                }
                "empty" | "disputed-empty" => Outcome::Pass(String::new()),
                "fault" | "disputed-fault" => Error::Setup("failed".into()).into(),
                _ => result.with_detail("partial\toutput\\end"),
            }
        } else {
            result
        }
    };
    if matches!(
        mode.as_str(),
        "single" | "exit-single" | "exit-final" | "reported-timeout" | "reported-refusal"
    ) {
        run(cases, check)?;
        if mode == "exit-final" && Worker::active() {
            return Err("failed final worker control".into());
        }
        return Ok(());
    }
    if mode == "exit-group" {
        return jillclimb_observations::run_grouped(
            cases,
            |_, b| *b != include_str!("peer_cases/main_3.raw.js"),
            |inputs| inputs.iter().map(|s| check(s)).collect(),
        );
    }
    let disputed: Option<&[&str]> = match mode.as_str() {
        "disputes" | "disputed-empty" | "disputed-fault" => Some(&["a", "b"]),
        "stale-dispute" => Some(&["absent"]),
        "duplicate-dispute" => Some(&["a", "a"]),
        _ => None,
    };
    if let Some(ids) = disputed {
        return run_with_disputes(
            cases,
            &[Dispute {
                reference: "control",
                cases: ids,
            }],
            check,
        );
    }
    run_batches(cases, 2, |inputs| {
        let mut results: Vec<_> = inputs.iter().map(|s| check(s)).collect();
        if inputs.len() == 2 {
            if mode == "missing" {
                results.pop();
            }
            if mode == "extra" {
                results.push(results[0].clone());
            }
        }
        results
    })
}

// Exercise the wire protocol without running guest code. Even an apparently
// valid prefix must lose credit if the rest of this group is malformed.
fn malformed_peer(mode: &str) -> Result<()> {
    let mut worker = Worker::connect(0..3)?;
    if worker.first() == 0 {
        worker.begin(0, 2)?;
        worker.reply("a", "pass", "partial sentinel")?;
        match mode {
            "wire-id" => worker.reply("c", "pass", "wrong ID")?,
            "wire-kind" => worker.reply("b", "unknown", "wrong kind")?,
            "wire-short" => return Ok(()),
            _ => return Err("unknown malformed peer control".into()),
        }
    } else {
        worker.begin(2, 1)?;
        worker.reply("c", "pass", "fresh process")?;
    }
    worker.finish_group()?;
    Ok(())
}

// A stalled peer waits until the watchdog closes the channel. Exiting on
// disconnect also lets the coverage runtime seal the child's profile.
fn watchdog() -> Result<()> {
    if Worker::active() {
        let mut worker = Worker::connect(0..2)?;
        worker.begin(worker.first(), 1)?;
        if worker.first() == 0 {
            assert_eq!(std::io::stdin().read(&mut [0])?, 0);
        } else {
            worker.reply("b", "pass", "after timeout")?;
            worker.finish_group()?;
        }
        return Ok(());
    }
    let mut supervisor = Supervisor::new(Duration::from_secs(2))?;
    assert!(matches!(
        supervisor.request(0, &["a".into()], false, |_, _| panic!("stalled reply")),
        Err(Failure::Timeout(status)) if status.success()
    ));
    let mut received = false;
    supervisor
        .request(1, &["b".into()], true, |kind, detail| {
            assert_eq!((kind, detail.as_str()), ("pass", "after timeout"));
            received = true;
            Ok(false)
        })
        .unwrap();
    assert!(received);
    Ok(())
}
