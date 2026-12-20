//! Assemble one Emscripten iteration of the pinned `JetStream` workload.
#![forbid(unsafe_code)]

use jillclimb_benchmark_inputs::{assemble, text, wasm};
use serde::Deserialize;

const CALL_SLOT: &str = "{call}";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Emscripten {
    scripts: Vec<String>,
    exit_status: Option<ExitCheck>,
    binary: String,
    note: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExitCheck {
    call: String,
    template: String,
}

fn main() {
    assemble(|recipe| {
        let case: Emscripten = serde_json::from_str(recipe).expect("invalid Emscripten recipe");
        let mut source = include_str!("generate_cases/shell.js").to_owned();
        let mut scripts = case
            .scripts
            .into_iter()
            .map(text)
            .collect::<Vec<_>>()
            .join("\n");
        if let Some(check) = case.exit_status {
            // The TSF and SQLite drivers discard the C return value.
            let call = text(check.call);
            let template = text(check.template);
            assert_eq!(
                template.matches(CALL_SLOT).count(),
                1,
                "expected one exit check slot"
            );
            assert_eq!(
                scripts.matches(&call).count(),
                1,
                "expected one call to {call}"
            );
            scripts = scripts.replace(&call, &template.replace(CALL_SLOT, &call));
        }
        source.push_str(&scripts);
        source.push_str(include_str!("generate_cases/iteration.raw.js"));
        wasm(&source, &[("binary", &case.binary)], &case.note)
    });
}
