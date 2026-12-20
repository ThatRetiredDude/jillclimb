//! Warm, single-threaded jillclimb measurements. Use `BENCH_CASE` to replace
//! the focused cases (or `*` for all), and `--test_arg` to filter by phase.
//! Each row is independent. Only the fixed-count runner produces scores.
#![forbid(unsafe_code)]

use divan::Bencher;
use jillclimb_benchmark_corpus::inputs;
use jillclimb_benchmark_plan::selected_phase;
use jillclimb_cases::Case;
use jillclimb_checked_divan::{self as harness, Phase, javascript_phases, measure};
use jillclimb_workload::{Embedding, Module, profile_execute, profile_json};

const DEFAULT_CASES: &str = "rows-100,base64-32mib,settled-2";

javascript_phases!(Case, selected(false), sample_module);

fn main() {
    harness::run();
}

fn selected(json: bool) -> Vec<&'static Case> {
    selected_phase(
        Case::all(),
        DEFAULT_CASES,
        |c| c.name,
        |c| c.is_json() == json,
    )
}

fn load(case: &Case) -> Vec<u8> {
    case.read(&inputs().join(case.name)).unwrap()
}

#[divan::bench(args = selected(true))]
fn parse_json(bencher: Bencher, case: &Case) {
    let input = load(case);
    let embedding = Embedding::json().unwrap();
    measure(
        bencher,
        || embedding.prepare().unwrap(),
        |state| profile_json(state, &input),
        |state, value| state.check_json(&input, value.unwrap()).unwrap(),
    );
}

fn sample_module(phase: Phase, bencher: Bencher, case: &Case) {
    let input = load(case);
    let module = Module::new(std::str::from_utf8(&input).unwrap()).unwrap();
    phase.bench(
        bencher,
        &module.source(),
        |program| {
            let state = module.embedding.prepare().unwrap();
            let completion = profile_execute(&state, program).unwrap();
            state.check_module(&module, completion).unwrap();
        },
        |bencher, program| {
            measure(
                bencher,
                || module.embedding.prepare().unwrap(),
                |state| profile_execute(state, program),
                |state, completion| state.check_module(&module, completion.unwrap()).unwrap(),
            )
        },
    );
}
