//! Run one upstream iteration with the shell's resources fixed to the pinned files.
#![forbid(unsafe_code)]

use std::fmt::Write;

use jillclimb_benchmarks::Suite;

const TEXT: &str = "utils/polyfills/fast-text-encoding/1.0.3/text.js";
const TRANSFORMERS: &str = "transformersjs/build/transformers.js";
const ONNX: &str = "transformersjs/build/onnxruntime-web/ort-wasm-simd-threaded.mjs";
const BERT: &[(&str, &str)] = &[
    ("transformersJsModule", TRANSFORMERS),
    ("onnxJsModule", ONNX),
    (
        "onnxWasmBinary",
        "transformersjs/build/onnxruntime-web/ort-wasm-simd-threaded.wasm",
    ),
    (
        "modelWeights",
        "transformersjs/build/models/Xenova/distilbert-base-uncased-finetuned-sst-2-english/onnx/model_uint8.onnx",
    ),
    (
        "modelConfig",
        "transformersjs/build/models/Xenova/distilbert-base-uncased-finetuned-sst-2-english/config.json",
    ),
    (
        "modelTokenizer",
        "transformersjs/build/models/Xenova/distilbert-base-uncased-finetuned-sst-2-english/tokenizer.json",
    ),
    (
        "modelTokenizerConfig",
        "transformersjs/build/models/Xenova/distilbert-base-uncased-finetuned-sst-2-english/tokenizer_config.json",
    ),
];
const PRELOAD: &str = include_str!("lib_cases/preload.js");
const RUN: &str = include_str!("lib_cases/run.raw.js");
// A missing callback would silently skip the upstream pixel checksum.
const VIDEO: &str = include_str!("lib_cases/video.js");

/// Initialize and run the selected workload, including its upstream checks.
///
/// # Panics
/// The workload name or pinned scripts have changed.
pub fn run(suite: &mut Suite, case: &str) {
    let (scripts, files, validate, note): (&[&str], &[(&str, &str)], _, _) = match case {
        "8bitbench-wasm" => (
            &[
                TEXT,
                "8bitbench/build/rust/pkg/emu_bench.js",
                "8bitbench/benchmark.js",
            ],
            &[
                ("wasmBinary", "8bitbench/build/rust/pkg/emu_bench_bg.wasm"),
                ("romBinary", "8bitbench/build/assets/program.bin"),
            ],
            VIDEO,
            "120 ticks and upstream frame checksum on the validation tick",
        ),
        "j2cl-box2d-wasm" => (
            &[
                "wasm/j2cl-box2d/benchmark.js",
                "wasm/j2cl-box2d/build/Box2dBenchmark_j2wasm_entry.js",
            ],
            &[(
                "wasmBinary",
                "wasm/j2cl-box2d/build/Box2dBenchmark_j2wasm_binary.wasm",
            )],
            include_str!("lib_cases/fixed_count.js"),
            "upstream runFixedCount(5) completed without trapping (no result exported)",
        ),
        "transformersjs-bert-wasm" => (
            &[
                TEXT,
                "transformersjs/benchmark.js",
                "transformersjs/task-bert.js",
            ],
            BERT,
            include_str!("lib_cases/validate.js"),
            "local module loaders, one single-threaded inference and upstream sentiment checks",
        ),
        _ => panic!("unknown workload {case}"),
    };
    let mut source = String::from(PRELOAD);
    for (key, path) in files {
        writeln!(
            source,
            include_str!("lib_cases/preload.js.in"),
            key = key,
            path = path
        )
        .unwrap();
    }
    for path in scripts {
        source.push_str(&suite.read(path));
        source.push_str("\n;\n");
    }
    if case == "transformersjs-bert-wasm" {
        modules(suite, &mut source);
    }
    source.push_str(RUN);
    source.push_str(validate);
    source.push_str(include_str!("lib_cases/catch.raw.js"));
    suite.run_wasm(case, &source, files, note);
}

// Provide only the two imports requested by the shell task. Keep both bundles
// lazy and strict, with the same scoped bindings as their module forms.
fn modules(suite: &Suite, source: &mut String) {
    source.push_str(include_str!("lib_cases/dynamic_import.raw.js"));
    for (key, path, exports, result) in [
        (
            "transformersJsModule",
            TRANSFORMERS,
            "\nexport {",
            "{env: __webpack_exports__env, pipeline: __webpack_exports__pipeline}",
        ),
        (
            "onnxJsModule",
            ONNX,
            "\nexport default ortWasmThreaded;",
            "{default: ortWasmThreaded}",
        ),
    ] {
        writeln!(
            source,
            include_str!("lib_cases/start_module.js.in"),
            key = key,
            path = path
        )
        .unwrap();
        let bundle = suite.read(path);
        let (body, _) = bundle.rsplit_once(exports).expect("pinned module exports");
        source.push_str(&body.replace("import.meta", "moduleMeta").replace(
            "import(/*webpackIgnore:true*/e)",
            "JetStream.dynamicImport(e)",
        ));
        writeln!(
            source,
            include_str!("lib_cases/return_result.js.in"),
            result = result
        )
        .unwrap();
    }
    source.push_str(include_str!("lib_cases/unexpected_module.raw.js"));
}
