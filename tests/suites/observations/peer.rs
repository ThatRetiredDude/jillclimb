//! Isolated negative controls for the supplemental test host.
#![forbid(unsafe_code)]

use std::env;

use jillclimb_observations::{Outcome, Result, run, run_batches};
use jillclimb_subject::{Error, Observed, Subject};

fn main() -> Result<()> {
    let subject = Subject::new()?;
    let mode = env::var("PROBE")?;
    let mut cases = vec![
        ("a".into(), "1 / -0 < 0"),
        ("b".into(), "2 * 2 === 5"),
        ("c".into(), "true"),
    ];
    match mode.as_str() {
        "duplicate" => cases[1].0 = "a".into(),
        "invalid" => cases[2].0 = "c\td".into(),
        "reorder" => cases.reverse(),
        _ => {}
    }
    let check = |source: &str| {
        println!("evaluating {source}");
        let result = Outcome::compare(subject.script(source), &Observed::Boolean(true));
        if matches!(result, Outcome::Mismatch(_)) {
            match mode.as_str() {
                "empty" => Outcome::Pass(String::new()),
                "fault" => Error::Setup("failed".into()).into(),
                _ => result.with_detail("partial\toutput\\end"),
            }
        } else {
            result
        }
    };
    if mode == "single" {
        return run(cases, check);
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
