//! Single-agent WebAssembly workloads in `JetStream` 3.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_benchmarks::Suite;

/// All twelve guest workloads must instantiate and complete their first iteration.
#[test]
fn wasm() {
    let mut suite = Suite::new("jetstream3-wasm", 12);
    for manifest in ["MANAGED", "MODELS"] {
        suite.add_manifest(std::env::var_os(manifest).unwrap());
    }
    for (names, run) in [
        (
            &[
                "tsf-wasm",
                "richards-wasm",
                "sqlite3-wasm",
                "argon2-wasm",
                "zlib-wasm",
            ][..],
            jillclimb_classic::run as fn(&mut Suite, &str),
        ),
        (
            &[
                "Dart-flute-todomvc-wasm",
                "Kotlin-compose-wasm",
                "dotnet-interp-wasm",
                "dotnet-aot-wasm",
            ],
            jillclimb_managed::run,
        ),
        (
            &[
                "8bitbench-wasm",
                "j2cl-box2d-wasm",
                "transformersjs-bert-wasm",
            ],
            jillclimb_models::run,
        ),
    ] {
        for name in names {
            if suite.is_selected(name) {
                run(&mut suite, name);
            } else {
                suite.run(name, &[], "", "");
            }
        }
    }
    suite.finish();
}
