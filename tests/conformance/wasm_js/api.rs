//! Run unmodified shell scripts with the WPT harness from the same spec archive.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::BTreeMap;
use std::path::Path;
use std::task::Poll;
use std::{env, fs};

use jillclimb_host::{Local, conformance_policy, poll, run};
use jillclimb_interpreter::{CompileOptions, Limit, Program, Resource, Value, compile};
use jillclimb_wasm_js_host::{Javascript, SERVICE, Wasm};
use willclimb_interpreter::Limits;

// Check registrations as well as WPT status. A premature shell completion
// must never turn missing assertions into a passing result.
const CASES: &[(&str, usize)] = &[
    ("constructor/compile.any.js", 15),
    ("constructor/instantiate-bad-imports.any.js", 212),
    ("constructor/instantiate.any.js", 63),
    ("constructor/multi-value.any.js", 3),
    ("constructor/toStringTag.any.js", 4),
    ("constructor/validate.any.js", 68),
    ("error-interfaces-no-symbol-tostringtag.js", 3),
    ("exception/basic.tentative.any.js", 6),
    ("exception/constructor.tentative.any.js", 6),
    ("exception/getArg.tentative.any.js", 5),
    ("exception/identity.tentative.any.js", 1),
    ("exception/is.tentative.any.js", 3),
    ("exception/jsTag.tentative.any.js", 3),
    ("exception/toString.tentative.any.js", 2),
    ("gc/casts.tentative.any.js", 11),
    ("gc/default-value.tentative.any.js", 4),
    ("gc/exported-object.tentative.any.js", 19),
    ("gc/i31.tentative.any.js", 6),
    ("global/constructor.any.js", 62),
    ("global/toString.any.js", 2),
    ("global/value-get-set.any.js", 69),
    ("global/valueOf.any.js", 2),
    ("instance/constructor-bad-imports.any.js", 106),
    ("instance/constructor-caching.any.js", 1),
    ("instance/constructor.any.js", 29),
    ("instance/exports.any.js", 4),
    ("instance/toString.any.js", 2),
    ("interface.any.js", 72),
    ("js-string/basic.any.js", 7),
    ("js-string/constants.any.js", 40),
    ("js-string/imports.any.js", 1),
    ("memory/buffer.any.js", 4),
    ("memory/constructor-memory64.any.js", 10),
    ("memory/constructor.any.js", 29),
    ("memory/grow-memory64.any.js", 8),
    ("memory/grow.any.js", 19),
    ("memory/toString.any.js", 2),
    ("module/constructor.any.js", 16),
    ("module/customSections.any.js", 9),
    ("module/exports.any.js", 11),
    ("module/imports.any.js", 11),
    ("module/toString.any.js", 2),
    ("prototypes.any.js", 5),
    ("table/constructor-memory64.any.js", 12),
    ("table/constructor.any.js", 41),
    ("table/get-set.any.js", 41),
    ("table/grow-memory64.any.js", 6),
    ("table/grow.any.js", 19),
    ("table/length.any.js", 4),
    ("table/toString.any.js", 2),
    ("tag/constructor.tentative.any.js", 6),
    ("tag/toString.tentative.any.js", 2),
];

const REPORT: &str = r#"
var wasmResult;
add_completion_callback((tests, status) => {
    const errors = [];
    if (status.status !== status.OK)
        errors.push("harness error " + status.status + " " + status.message);
    for (const t of tests) {
        if (t.status !== t.PASS)
            errors.push(t.status + " " + t.name + " " + t.message);
    }
    wasmResult = errors.length ? errors.join("\n") : String(tests.length);
});
"#;

type Programs = BTreeMap<String, Program<Vec<u8>>>;

fn script(spec: &Path, name: &str, cache: &mut Programs) -> Result<usize, String> {
    let mut policy = conformance_policy();
    if name.starts_with("js-string/") {
        policy.set(Resource::MemoryBytes, Limit::Finite(1024 * 1024 * 1024));
    }
    let wasm = Wasm::with_limits(extension_wasm::WEB_LIMITS);
    let host = Javascript::new(&wasm, policy.clone(), Limits::default());
    let realm = run(extension_wasm::realm(&host, &policy, SERVICE))
        .map_err(|e| format!("installing extension: {e:?}"))?;
    let mut execute = |source: String| {
        if !cache.contains_key(&source) {
            let program = run(compile(&Local, &source, CompileOptions::default(), &policy))
                .map_err(|e| format!("compilation: {e:?}"))?;
            cache.insert(source.clone(), program);
        }
        let Poll::Ready(result) = poll(realm.execute(&cache[&source])) else {
            return Err("execution exhausted test host credit".to_owned());
        };
        result.map_err(|e| format!("execution: {e:?}"))
    };
    let read =
        |path: &Path| fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()));
    execute("var self = globalThis;".into())?;
    execute(read(&spec.join("harness/testharness.js"))?)?;
    execute(REPORT.into())?;

    let root = spec.join("js-api");
    let path = root.join(name);
    let text = read(&path)?;
    let mut shell = false;
    for line in text.lines().take_while(|s| s.starts_with("// META: ")) {
        if let Some(globals) = line.strip_prefix("// META: global=") {
            shell = globals.split(',').any(|g| g == "jsshell");
        }
        if let Some(helper) = line.strip_prefix("// META: script=") {
            let file = match helper.strip_prefix("/wasm/jsapi/") {
                Some(relative) => root.join(relative),
                None => path.with_file_name(helper),
            };
            execute(read(&file)?).map_err(|e| format!("{helper}: {e}"))?;
        }
    }
    if !shell {
        return Err("missing jsshell scope".into());
    }
    // This upstream script calls nulls without importing it. Supply the
    // same helper as table/grow.any.js, leaving both tests unchanged.
    if name == "table/grow-memory64.any.js" {
        execute("function nulls(n) { return Array(n).fill(null); }".into())?;
    }
    execute(text)?;
    // The WPT shell environment detects registration completion in its first
    // promise job, so only begin draining jobs after loading the final script.
    while run(realm.run_next_job()).map_err(|e| format!("promise job: {e:?}"))? {}
    let Value::String(id) = execute("wasmResult".into())? else {
        return Err("WPT completion callback did not run".into());
    };
    let result = realm.with_string(id, String::from_utf16_lossy).unwrap();
    match result.parse() {
        Ok(0) => Err("no subtests registered".into()),
        Ok(count) => Ok(count),
        Err(_) => Err(result),
    }
}

/// Each selected shell script must finish every registered subtest successfully
/// in its own realm, including asynchronous checks and setup.
#[test]
fn api() {
    let license = env::var("SPEC_LICENSE").unwrap();
    let spec = Path::new(&license).parent().unwrap();
    let mut cache = Programs::new();
    let mut passed = 0;
    let mut failed = 0;
    // Allow developers to try additional upstream files without weakening
    // the selected suite's checks or editing any upstream inputs.
    let extra = env::var("WASM_JS_EXTRA").unwrap_or_default();
    let cases = CASES.iter().map(|&(name, n)| (name, Some(n)));
    for (name, expected) in cases.chain(extra.split_whitespace().map(|p| (p, None))) {
        match script(spec, name, &mut cache) {
            Ok(count) => {
                if let Some(expected) = expected {
                    assert_eq!(count, expected, "{name}");
                }
                println!("{name} passed {count}");
                passed += count;
            }
            Err(message) => {
                eprintln!("{name} failed\n{message}");
                failed += 1;
            }
        }
    }
    assert_eq!(failed, 0, "WebAssembly JS API scripts failed");
    println!("{passed} WebAssembly JS API subtests passed");
    let dir = env::var("TEST_UNDECLARED_OUTPUTS_DIR").unwrap();
    fs::write(Path::new(&dir).join("subtests"), passed.to_string()).unwrap();
}
