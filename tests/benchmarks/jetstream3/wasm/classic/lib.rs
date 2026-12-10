//! Run one complete `JetStream` Emscripten iteration, including its JS glue.

#![forbid(unsafe_code)]

use jillclimb_benchmarks::Suite;

const SHELL: &str = r#"
function print() {}
globalThis.console = {log: print, error: print, warn: print, debug: print};
globalThis.performance = {now: Date.now};
globalThis.Module = {preRun: [], postRun: [], noInitialRun: true, print, printErr: print};
globalThis.JetStream = {preload: {wasmBinary: "binary"}, getBinary: benchmarkBytes};
"#;

const ITERATION: &str = r#"
;(async () => {
    const bench = new Benchmark();
    await bench.init();
    await bench.runIteration(0);
    if (bench.validate) bench.validate(1);
    return true;
})().catch(e => { throw String(e); })
"#;

/// Assemble the pinned scripts in `JetStream` loading order.
///
/// # Panics
/// The workload or a pinned input does not match the inventory.
pub fn run(suite: &mut Suite, case: &str) {
    let (dir, binary, note) = match case {
        "tsf-wasm" => (
            "wasm/TSF",
            "wasm/TSF/build/tsf.wasm",
            "50 programs, check exit status",
        ),
        "richards-wasm" => (
            "wasm/richards",
            "wasm/richards/build/richards.wasm",
            "200000 tasks, separate JS to Wasm calls and upstream counter checks",
        ),
        "sqlite3-wasm" => (
            "sqlite3",
            "sqlite3/build/jswasm/speedtest1.wasm",
            "speedtest1 --size 2 --vfs unix, check exit status",
        ),
        "argon2-wasm" => (
            "wasm/argon2",
            "wasm/argon2/build/argon2.wasm.z",
            "hash and verify all nine passwords",
        ),
        "zlib-wasm" => (
            "wasm/zlib",
            "wasm/zlib/build/zlib.wasm",
            "ten compression cycles and bytewise roundtrip check",
        ),
        _ => unreachable!("unknown Emscripten benchmark {case}"),
    };
    let mut source = SHELL.to_owned();
    let mut driver = suite.read(&format!("{dir}/benchmark.js"));
    let glue = suite.read(&format!(
        "{}.js",
        binary.trim_end_matches(".z").trim_end_matches(".wasm")
    ));
    if case == "sqlite3-wasm" {
        // SQLite's driver installs the VFS configuration before loading the glue.
        source.push_str(&suite.read("utils/polyfills/fast-text-encoding/1.0.3/text.js"));
        source.push('\n');
        check_status(
            &mut driver,
            r#"wasm.xCall("wasm_main", argv.length, wasm.scopedAllocMainArgv(argv))"#,
        );
        source.push_str(&driver);
        source.push('\n');
        source.push_str(&glue);
    } else {
        if case == "tsf-wasm" {
            check_status(&mut driver, "Module._runIteration(50)");
        }
        source.push_str(&glue);
        source.push('\n');
        source.push_str(&driver);
    }
    source.push_str(ITERATION);
    suite.run_wasm(case, &source, &[("binary", binary)], note);
}

// These two upstream drivers discard the C return value. Reject failed runs.
fn check_status(driver: &mut String, call: &str) {
    assert_eq!(driver.matches(call).count(), 1);
    *driver = driver.replace(
        call,
        &format!("if ({call} !== 0) throw Error('benchmark failed')"),
    );
}
