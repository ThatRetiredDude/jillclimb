#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::io::Write;
use std::process::{Command, Output, Stdio};

fn embedder() -> Command {
    Command::new(
        env::current_dir()
            .unwrap()
            .join(env::var_os("EMBEDDER").unwrap()),
    )
}

fn send(bytes: &[u8]) -> Output {
    send_lane(bytes, &[])
}

fn send_lane(bytes: &[u8], lane: &[&str]) -> Output {
    let mut child = embedder()
        .arg("--conformance")
        .args(lane)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    child.wait_with_output().unwrap()
}

fn request(mode: &str, source: &str) -> String {
    request_parts(mode, &[source])
}

fn request_parts(mode: &str, parts: &[&str]) -> String {
    let output = send(&frame(mode, parts));
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

fn raw(source: &str) -> String {
    request_parts("script", &[source, "a.js", "default"])
}

fn frame(mode: &str, parts: &[&str]) -> Vec<u8> {
    let mut payload = mode.as_bytes().to_vec();
    for part in parts {
        write!(payload, " {}", part.len()).unwrap();
    }
    payload.push(b'\n');
    for part in parts {
        payload.extend_from_slice(part.as_bytes());
    }
    let mut bytes = u32::try_from(payload.len()).unwrap().to_le_bytes().to_vec();
    bytes.extend_from_slice(&payload);
    bytes
}

/// The standalone host prints the result of executing verified bytecode.
#[test]
fn example() {
    let output = embedder().output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"7\n");
    assert!(output.stderr.is_empty());
}

/// A script can pass only if compilation and execution both succeed.
#[test]
fn script() {
    assert_eq!(request("script", "1 +\n2 * 3"), "ok\n");
    assert_eq!(request("script", "/*"), "parse SyntaxError\n");
    assert_ne!(request("script", "throw 1;"), "ok\n");
}

/// Only the test source can produce a parse verdict. Invalid or throwing
/// preludes and an absent completion signal must never count as success.
#[test]
fn test_phases() {
    let context = |mode, source, helper| {
        request_parts(
            mode,
            &[source, "probe.js", "default", "harness/helper.js", helper],
        )
    };
    assert_eq!(context("script", "1;", "2;"), "ok\n");
    assert_eq!(context("script", "/*", "2;"), "parse SyntaxError\n");
    assert_eq!(context("module", "/*", "2;"), "parse SyntaxError\n");
    assert_eq!(context("script", "1;", "/*"), "unsupported\n");
    assert_eq!(context("script", "1;", "throw 2;"), "unsupported\n");
    assert_ne!(context("script", "throw 1;", "2;"), "ok\n");
    assert_ne!(context("async-script", "1;", "2;"), "ok\n");
}

/// Only the prelude's own constructor and prototype identify its
/// ordinary runtime errors. Forged names and getters cannot supply it.
#[test]
fn harness_constructor_identity() {
    let helper = "function Test262Error(message) { this.message = message }";
    let context = |mode, source, helper| {
        request_parts(
            mode,
            &[source, "a.js", "default", "harness/helper.js", helper],
        )
    };
    let subject = "throw new Test262Error('expected')";
    for mode in ["script", "module"] {
        assert_eq!(context(mode, subject, helper), "throw Test262Error\n");
        assert_eq!(
            context(mode, "throw new TypeError()", helper),
            "throw TypeError\n"
        );
        assert_eq!(context(mode, "/*", helper), "parse SyntaxError\n");
        assert_eq!(
            context(
                mode,
                subject,
                "function Test262Error(){}; throw new Test262Error()"
            ),
            "unsupported\n"
        );
    }
    assert_eq!(
        raw("function Test262Error(){}; throw new Test262Error()"),
        "failure\n"
    );
    for source in [
        "throw 'Test262Error'",
        "throw { name: 'Test262Error' }",
        "throw { constructor: Test262Error }",
        "throw new (function Test262Error() {})()",
        "Test262Error = function Test262Error(){}; throw new Test262Error()",
        "Object.defineProperty(Test262Error, 'name', {value:'Other'}); throw new Test262Error()",
        "Test262Error.prototype = { constructor: Test262Error }; throw new Test262Error()",
        "Test262Error.prototype.constructor = Error; throw new Test262Error()",
        "Object.defineProperty(Test262Error.prototype, 'constructor', {get(){return Test262Error}}); throw new Test262Error()",
        "let o = new Test262Error(); Object.defineProperty(o, 'constructor', {get(){return Test262Error}}); throw o",
        "throw new Proxy(new Test262Error(), {})",
    ] {
        assert_eq!(context("script", source, helper), "failure\n", "{source}");
    }
    assert_eq!(
        context(
            "async-script",
            "print('Test262:AsyncTestFailure:x'); throw new Test262Error()",
            helper
        ),
        "failure\n"
    );
}

/// The module goal isolates declarations, inherits the global prelude
/// and distinguishes parse errors, denied dependencies and guest throws.
#[test]
fn standalone_modules() {
    let module = |source| {
        request_parts(
            "module",
            &[
                source,
                "root.js",
                "default",
                "harness/globals.js",
                "let local = 3; function read() { return local; }",
                "./irrelevant.js",
                "/*",
            ],
        )
    };
    assert_eq!(
        module("export let local = 4; if (this !== undefined || read() !== 3) throw 1;"),
        "ok\n"
    );
    assert_eq!(module("with ({}) {}"), "parse SyntaxError\n");
    assert_eq!(module("export const x = 1; x = 2;"), "throw TypeError\n");
    assert_eq!(module("import './absent.js'; throw 1;"), "unsupported\n");
    let asynchronous = |source| request_parts("async-module", &[source, "root.js", "default"]);
    assert_eq!(asynchronous("export default 1;"), "failure\n");
    assert_eq!(
        asynchronous("Promise.resolve().then(function(){print('Test262:AsyncTestComplete')});"),
        "ok\n"
    );
}

/// Resolve transitive imports by exact name, including an escaped
/// specifier and a cycle back to the root. Observe live exported cells.
#[test]
fn module_graph() {
    let source = r"
        import {count, increment} from './\u0062.js';
        export function initial() { return 40; }
        if (count !== 40) throw 1;
        increment();
        if (count !== 41) throw 2;";
    assert_eq!(
        request_parts(
            "module",
            &[
                source,
                "root.js",
                "default",
                "./b.js",
                "export * from './c.js';",
                "./c.js",
                "import {initial} from './root.js'; export let count = initial();
             export function increment() { count++; }",
            ]
        ),
        "ok\n"
    );
}

/// Only a genuine dependency or linking error may provide a resolution
/// verdict. A guest throw from dependency evaluation remains a runtime error.
#[test]
fn module_phases() {
    let module = |subject, dependency| {
        request_parts(
            "module",
            &[subject, "root.js", "default", "./dep.js", dependency],
        )
    };
    let imports = "import {item} from './dep.js';";
    assert_eq!(module("import", "/*"), "parse SyntaxError\n");
    assert_eq!(module(imports, "/*"), "resolution SyntaxError\n");
    assert_eq!(module(imports, "throw 1;"), "resolution SyntaxError\n");
    assert_eq!(
        module(imports, "export const item = 1; item = 2;"),
        "throw TypeError\n"
    );
    assert_eq!(module("import './absent.js';", "/*"), "unsupported\n");
    assert_eq!(module("import '../dep.js';", "/*"), "unsupported\n");
    assert_eq!(
        request_parts(
            "module",
            &["import './a.json';", "root.js", "default", "./a.json", "/*"]
        ),
        "unsupported\n"
    );
    for files in [
        ["./dep.js", "", "./dep.js", "/*"],
        ["./root.js", "", "./dep.js", ""],
    ] {
        let mut parts = vec![imports, "root.js", "default"];
        parts.extend(files);
        let output = send(&frame("module", &parts));
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
}

/// Fixture identity follows the exact decoded name. Equivalent escapes
/// reuse a key, while byte-identical modules with different names stay distinct.
#[test]
fn fixture_identities() {
    let source = r"
        import {id as first} from './é.js';
        import {id as again} from './\u00e9.js';
        import {id as second} from './e\u0301.js';
        if (first !== again || first === second) throw new Error();";
    let dependency = "export const id = {};";
    assert_eq!(
        request_parts(
            "module",
            &[
                source,
                "root.js",
                "default",
                "./é.js",
                dependency,
                "./e\u{301}.js",
                dependency
            ]
        ),
        "ok\n"
    );
}

/// Unrequested files remain inert in both goals. An ambiguous fixture
/// frame cannot masquerade as a guest parse error, even for a script.
#[test]
fn fixture_frame_validation() {
    for mode in ["script", "module"] {
        let mut bytes = frame(mode, &["42;", "root.js", "default", "./unused.js", "x"]);
        *bytes.last_mut().unwrap() = 0xff;
        let result = send(&bytes);
        assert!(result.status.success());
        assert_eq!(result.stdout, b"ok\n");
        let bytes = frame(
            mode,
            &["/*", "root.js", "default", "./a.js", "", "./a.js", ""],
        );
        let result = send(&bytes);
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
    }
}

/// Concurrent and chained requests reuse the same namespace and live
/// bindings. The dependency body runs only once in either root goal.
#[test]
fn dynamic_fixture_identity() {
    let source = r"
        globalThis.count = 0;
        Promise.all([import('./a.js'), import('./\u0061.js')]).then(pair => {
            if (pair[0] !== pair[1] || count !== 1) throw new Error();
            return import('./a.js').then(third => {
                pair[0].advance();
                if (third === pair[0] && third.value === 42 && count === 1)
                    print('Test262:AsyncTestComplete');
            });
        });";
    for mode in ["async-script", "async-module"] {
        assert_eq!(
            request_parts(
                mode,
                &[
                    source,
                    "root.js",
                    "default",
                    "./a.js",
                    "export {value, advance} from './b.js';",
                    "./b.js",
                    "globalThis.count++; export let value = 41; export function advance(){ value++ }",
                    "./unused.js",
                    "/*",
                ]
            ),
            "ok\n"
        );
    }
}

/// Separate evaluation graphs cannot execute a shared dependency twice.
/// Early success, a guest throw and byte-identical referrers cannot hide it.
#[test]
fn dynamic_overlap() {
    for dependency in ["import './c.js';", "import('./c.js');"] {
        for finish in [
            "print('Test262:AsyncTestComplete')",
            "throw new TypeError()",
        ] {
            let source = format!("import('./a.js'); import('./b.js'); {finish}");
            assert_eq!(
                request_parts(
                    "async-script",
                    &[
                        &source,
                        "root.js",
                        "default",
                        "./a.js",
                        dependency,
                        "./b.js",
                        dependency,
                        "./c.js",
                        "globalThis.ran = true;",
                    ]
                ),
                "unsupported\n",
                "{dependency} {finish}"
            );
        }
    }
    assert_eq!(
        request_parts("module", &["import('./root.js')", "root.js", "default"],),
        "unsupported\n"
    );
    assert_eq!(
        request_parts(
            "script",
            &[
                "import('./missing.js'); throw new TypeError()",
                "root.js",
                "default",
                "./granted.js",
                "",
            ]
        ),
        "unsupported\n"
    );
}

/// Separate names with identical images still denote distinct modules.
/// Repeat grants to the same importing source preserve namespace identity.
#[test]
fn distinct_named_images() {
    let source = "
        Promise.all([import('./a.js'), import('./b.js'), import('./a.js')]).then(([a,b,c]) => {
            if (a !== b && a === c && a.x !== b.x) print('Test262:AsyncTestComplete');
        });";
    let module = "export const x = {};";
    assert_eq!(
        request_parts(
            "async-script",
            &[
                source, "root.js", "default", "./a.js", module, "./b.js", module
            ],
        ),
        "ok\n"
    );
}

/// Each invocation authorizes its own fixture bytes. A stale registry
/// or program from the preceding request cannot answer a new import.
#[test]
fn dynamic_grant_lifetime() {
    let subject = "import('./dep.js').then(m => {
        if (m.value === 42) print('Test262:AsyncTestComplete');
        else print('Test262:AsyncTestFailure:wrong value');
    })";
    let mut frames = Vec::new();
    for dependency in ["export let value = 42;", "export let value = 41;"] {
        frames.extend(frame(
            "async-script",
            &[subject, "root.js", "default", "./dep.js", dependency],
        ));
    }
    frames.extend(frame("async-script", &[subject, "root.js", "default"]));
    let result = send(&frames);
    assert!(result.status.success());
    assert_eq!(result.stdout, b"ok\nfailure\nunsupported\n");
}

/// Calling a primary closure from a child preserves its referrer. A
/// child closure cannot borrow the caller's grant or hide a denial.
#[test]
fn fixture_grants_follow_defining_realm() {
    let primary = r"
        const child = $262.createRealm();
        child.global.load = () => import('./dep.js');
        Promise.all([child.evalScript('load()'), import('./dep.js')]).then(pair => {
            if (pair[0] === pair[1] && pair[0].owner === $262)
                print('Test262:AsyncTestComplete');
            else print('Test262:AsyncTestFailure:wrong owner');
        });";
    let foreign = r#"
        const load = $262.createRealm().evalScript("() => import('./dep.js')");
        print('Test262:AsyncTestComplete');
        Promise.resolve().then(load);"#;
    for mode in ["async-script", "async-module"] {
        let mut frames = Vec::new();
        for (source, file) in [
            (primary, "export const owner = $262;"),
            (primary, "export const owner = null;"),
            (foreign, "export const owner = $262;"),
        ] {
            frames.extend(frame(
                mode,
                &[source, "root.js", "default", "./dep.js", file],
            ));
        }
        frames.extend(frame("script", &["import('./dep.js');"]));
        let output = send(&frames);
        assert!(output.status.success());
        assert_eq!(output.stdout, b"ok\nfailure\nunsupported\nunsupported\n");
        assert!(output.stderr.is_empty());
    }
}

/// A malformed request target or a missing export rejects the import
/// promise. Only a genuine body throw can supply an evaluation error.
#[test]
fn dynamic_fixture_errors() {
    for (dependency, kind) in [
        ("/*", "SyntaxError"),
        ("import {absent} from './ok.js';", "SyntaxError"),
        ("throw new RangeError();", "RangeError"),
    ] {
        let subject = format!(
            "import('./dep.js').catch(e => {{
                 if (e.constructor === {kind}) print('Test262:AsyncTestComplete');
             }});"
        );
        assert_eq!(
            request_parts(
                "async-script",
                &[
                    &subject, "root.js", "default", "./dep.js", dependency, "./ok.js", "",
                ]
            ),
            "ok\n"
        );
    }
}

/// An explicit denial cannot become a guest success or an ordinary
/// rejected promise. Unpaired surrogates cannot alias replacement characters.
#[test]
fn dynamic_fixture_denials() {
    for name in [
        "../dep.js",
        "dep.js",
        "./absent.js",
        "./root.js",
        "./file.json",
        "./data.txt",
        r"./\ud800.js",
    ] {
        let source = format!(
            "import('{name}').catch(() => print('Test262:AsyncTestComplete'));
             print('Test262:AsyncTestComplete');"
        );
        assert_eq!(
            request_parts(
                "async-script",
                &[
                    &source,
                    "root.js",
                    "default",
                    "./dep.js",
                    "1;",
                    "./file.json",
                    "1;",
                    "./data.txt",
                    "1;",
                    "./\u{fffd}.js",
                    "1;",
                ]
            ),
            "unsupported\n",
            "{name}"
        );
    }
    let mut invalid = frame(
        "async-script",
        &[
            "import('./dep.js').catch(() => print('Test262:AsyncTestComplete'));",
            "root.js",
            "default",
            "./dep.js",
            "x",
        ],
    );
    *invalid.last_mut().unwrap() = 0xff;
    let output = send(&invalid);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"unsupported\n");
}

/// Harness setup cannot queue a granted fixture request or satisfy
/// a negative evaluation with an error from a prelude.
#[test]
fn prelude_fixture_grant() {
    let parts = [
        "throw new TypeError();",
        "root.js",
        "default",
        "harness/prelude.js",
        "import('./dep.js');",
        "./dep.js",
        "throw new TypeError();",
    ];
    for mode in ["script", "module"] {
        assert_eq!(request_parts(mode, &parts), "unsupported\n");
    }
}

/// All clock reads within one request share a deterministic timeline.
/// Success and inverted checks must replay in separate fresh requests.
#[test]
fn request_clock() {
    let probe = "const start = Date.now();
        const next = new Date().getTime();
        const child = $262.createRealm().evalScript('Date.now()');
        import('./clock.js').then(m => {
            const end = Date.now();
            if (start === 0 && next === 1 && child === 2 && m.time === 3 && end === 4)
                print('Test262:AsyncTestComplete');
            else print('Test262:AsyncTestFailure:unexpected time');
        });";
    let mut frames = Vec::new();
    for mode in ["async-module", "async-script"] {
        for fixture in [
            "export const time = Date.now()",
            "export const time = -Date.now()",
        ] {
            frames.extend(frame(
                mode,
                &[probe, "m.js", "default", "./clock.js", fixture],
            ));
        }
    }
    let output = send(&frames);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"ok\nfailure\nok\nfailure\n");
    assert!(output.stderr.is_empty());
}

/// Reused helper code must execute in each fresh global environment.
/// A changed script under the same filename must never use the old code.
#[test]
fn helper_identity() {
    let subject = "if (x !== 1) throw 1; x = 9;";
    let mut requests = Vec::new();
    for helper in ["let x = 1;", "let x = 1;", "throw 2;", "let x = 1;"] {
        requests.extend(frame(
            "script",
            &[subject, "a.js", "default", "harness/helper.js", helper],
        ));
    }
    let output = send(&requests);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"ok\nok\nunsupported\nok\n");
}

/// Module tests receive the original hidden constructor only on the host
/// object. Invocation and construction both produce guest type errors.
#[test]
fn hidden_constructor() {
    let module = |source| request_parts("module", &[source, "x.js", "default"]);
    assert_eq!(
        module(
            "
        if ('AbstractModuleSource' in globalThis) throw 1;
        let source = $262.AbstractModuleSource;
        if (typeof source !== 'function' || source.prototype.constructor !== source) throw 2;
    "
        ),
        "ok\n"
    );
    assert_eq!(module("$262.AbstractModuleSource()"), "throw TypeError\n");
    assert_eq!(
        module("new $262.AbstractModuleSource()"),
        "throw TypeError\n"
    );
}

/// A missing HTMLDDA property is also falsy. Require the actual callable
/// object, including strict identity, nullish handling and method dispatch.
#[test]
fn web_host_object() {
    let source = "
        let object = $262.IsHTMLDDA;
        if (object === undefined || object === null || object !== (object ?? 1)) throw 1;
        if (object || typeof object !== 'undefined' || !(object == null)) throw 2;
        if (object() !== null || object('') !== null || object?.() !== null) throw 3;";
    assert_eq!(
        request_parts("script", &[source, "x.js", "default"]),
        "ok\n"
    );
    assert_ne!(
        request_parts(
            "script",
            &[
                "if ($262.IsHTMLDDA !== undefined) throw 1;",
                "x.js",
                "default"
            ]
        ),
        "ok\n"
    );
}

/// Raw scripts see the real global object. A denied service is terminal
/// even inside a guest catch block.
#[test]
fn host_bindings() {
    assert_eq!(
        raw("if ($262.global !== globalThis || typeof print !== 'function') throw 1;"),
        "ok\n"
    );
    assert_eq!(
        raw("try { $262.agent.start(''); } catch (e) {}"),
        "unsupported\n"
    );
}

/// Direct eval can observe the caller. A constructor uses the global
/// environment. Syntax errors in guest-generated code occur at runtime.
#[test]
fn generated_source() {
    assert_eq!(
        raw(
            "var x = 7; function f(x) { return eval('x') + Function('return x')(); }
             if (f(5) !== 12) throw 1;"
        ),
        "ok\n"
    );
    assert_eq!(raw("eval('/*')"), "throw SyntaxError\n");
    assert_eq!(raw("Function('/*')"), "throw SyntaxError\n");
    assert_eq!(raw("eval('1';"), "parse SyntaxError\n");
    assert_eq!(
        raw("try { eval('$262.agent.start(1)') } catch(e) {}"),
        "unsupported\n"
    );
}

/// Host-requested script evaluation shares the global environment.
/// Declarations persist and a syntax error is thrown into the calling script.
#[test]
fn host_script() {
    assert_eq!(
        raw("let x = 7;
            function f(x) { return $262.evalScript('let y = x; y'); }
            if (f(9) !== 7 || y !== 7) throw 1;"),
        "ok\n"
    );
    assert_eq!(raw("$262.evalScript('/*')"), "throw SyntaxError\n");
    assert_eq!(raw("$262.evalScript(7)"), "throw TypeError\n");
    assert_eq!(raw("$262.gc()"), "throw Error\n");
    assert_eq!(
        raw("try { $262.evalScript('$262.agent.getReport()') } catch(e) {}"),
        "unsupported\n"
    );
}

/// Secondary globals repeat the explicit host API without inheriting
/// any prelude or state from the realm that created them.
#[test]
fn secondary_realms() {
    let code = "
        let other = $262.createRealm();
        if (other.global.$262 !== other || other.global.Object === Object) throw 1;
        if (other.global.secret !== undefined || typeof other.global.print !== 'function') throw 2;
        if (typeof other.AbstractModuleSource !== 'function' ||
            other.AbstractModuleSource === $262.AbstractModuleSource ||
            'AbstractModuleSource' in other.global) throw 3;
        if (other.IsHTMLDDA === $262.IsHTMLDDA || other.IsHTMLDDA() !== null) throw 4;
        let evaluate = other.evalScript;
        if (evaluate.call($262, 'var secret = 23; this;') !== other.global) throw 5;
        if (other.global.secret !== 23 || secret !== 7) throw 6;
        let third = evaluate('$262.createRealm()');
        if (third.global.secret !== undefined || third.global.Object === other.global.Object) throw 7;
        if (third.evalScript('globalThis.$262') !== third) throw 8;
        try { evaluate('/*'); throw 9; } catch (e) {
            if (e.constructor !== other.global.SyntaxError) throw 10;
        }
        for (const key of ['$262', 'print']) {
            let d = Object.getOwnPropertyDescriptor(other.global, key);
            if (!d.writable || !d.configurable || d.enumerable) throw 11;
        }
        if ($262.evalScript.call(other, 'this') !== globalThis) throw 12;";
    for mode in ["script", "module"] {
        assert_eq!(
            request_parts(
                mode,
                &[
                    code,
                    "r.js",
                    "default",
                    "harness/helper.js",
                    "var secret = 7"
                ]
            ),
            "ok\n"
        );
    }
}

/// Secondary realms cannot grant agents or leak host bindings into a
/// subsequent plain script. A denied call survives guest catch blocks.
#[test]
fn secondary_authority() {
    let mut bytes = frame(
        "script",
        &[
            "try { $262.createRealm().evalScript('$262.agent.start()') } catch (e) {}
             throw new TypeError()",
            "r.js",
            "default",
        ],
    );
    bytes.extend(frame(
        "script",
        &["if ('$262' in globalThis || 'print' in globalThis) throw 1"],
    ));
    let result = send(&bytes);
    assert!(result.status.success());
    assert_eq!(result.stdout, b"unsupported\nok\n");
}

/// Print signals from a secondary realm are visible only to this
/// test. Duplicating a signal across realms is still an error.
#[test]
fn print_across_realms() {
    let done = "$262.createRealm().global.print('Test262:AsyncTestComplete');";
    let duplicate = format!("{done} print('Test262:AsyncTestComplete')");
    let mut bytes = Vec::new();
    for code in [done, &duplicate, ""] {
        bytes.extend(frame("async-script", &[code, "r.js", "default"]));
    }
    let result = send(&bytes);
    assert!(result.status.success());
    assert_eq!(result.stdout, b"ok\nfailure\nfailure\n");
}

/// Detachment affects all aliases. An explicit undefined key, a shared
/// buffer and an invalid receiver cause genuine guest type errors.
#[test]
fn host_detachment() {
    assert_eq!(
        raw("let a = new ArrayBuffer(4); let b = a;
            $262.detachArrayBuffer(a); if (b.byteLength !== 0) throw 1;"),
        "ok\n"
    );
    for expr in [
        "{}",
        "new ArrayBuffer(4), undefined",
        "new SharedArrayBuffer(4)",
    ] {
        assert_eq!(
            raw(&format!("$262.detachArrayBuffer({expr});")),
            "throw TypeError\n"
        );
    }
}

/// Completion must be observed once, during the current subject or a
/// drained reaction. Neither another request nor a prelude may supply it.
#[test]
fn async_signal() {
    let done = "print('Test262:AsyncTestComplete');";
    let fail = "print('Test262:AsyncTestFailure:Error: failed');";
    let mode = "async-script";
    let mut requests = Vec::new();
    for source in [
        &format!("Promise.resolve(1).then(function(){{{done}}});"),
        "1;",
        &format!("{done}{fail}"),
        &format!("{fail}{done}"),
        &format!("{done}{done}"),
        "print('Test262:AsyncTestComplete!');",
    ] {
        requests.extend(frame(mode, &[source, "a.js", "default"]));
    }
    requests.extend(frame(
        mode,
        &["1;", "a.js", "default", "harness/bad.js", done],
    ));
    let output = send(&requests);
    assert!(output.status.success());
    assert_eq!(
        output.stdout,
        b"ok\nfailure\nfailure\nfailure\nfailure\nfailure\nfailure\n"
    );
}

/// A guest exception cannot overwrite a failed async assertion. An
/// unavailable agent cannot report any phase of a negative test.
#[test]
fn contradictory_observations() {
    let failed = "print('Test262:AsyncTestFailure:assertion'); throw new TypeError()";
    for mode in ["async-script", "async-module"] {
        assert_eq!(
            request_parts(mode, &[failed, "a.js", "default"]),
            "failure\n"
        );
        let denied = "print('Test262:AsyncTestFailure:assertion'); $262.agent.start('')";
        assert_eq!(
            request_parts(mode, &[denied, "a.js", "default"]),
            "unsupported\n"
        );
    }
    for mode in ["script", "module"] {
        assert_eq!(
            request_parts(mode, &["/*", "a.js", "true"]),
            if mode == "module" {
                "unsupported\n"
            } else {
                "parse SyntaxError\n"
            }
        );
        assert_eq!(
            request_parts(mode, &["/*", "a.js", "false"]),
            "parse SyntaxError\n"
        );
    }
}

/// Detached async assertions may fail on either side of a completion
/// signal. Require an actual handler, including across secondary globals.
#[test]
fn detached_subject_rejections() {
    let mut bytes = Vec::new();
    let mut replies = String::new();
    let mut diagnostics = String::new();
    let mut ordinal = 2;
    for mode in ["script", "async-script", "module", "async-module"] {
        let done = if mode.starts_with("async-") {
            "print('Test262:AsyncTestComplete');"
        } else {
            ""
        };
        for (body, handled) in [
            ("Promise.reject('private');", false),
            ("void (async function() { await 1; throw 2 })();", false),
            ("Promise.reject(3).then(() => 4);", false),
            (
                "var p = $262.createRealm().global.Promise.reject(4); Object.setPrototypeOf(p, null);",
                false,
            ),
            ("Promise.reject(3).then(() => 4).catch(() => {});", true),
            (
                "var p = Promise.reject(5); Promise.resolve().then(() => p.catch(() => {}));",
                true,
            ),
            ("new Promise(() => {});", true),
        ] {
            let source = format!("{body} {done}");
            bytes.extend(frame(mode, &[&source, "a.js", "default"]));
            if handled {
                replies.push_str("ok\n");
            } else {
                replies.push_str("unsupported\n");
                diagnostics.push_str(&format!(
                    "request {ordinal}: unhandled promise rejection after ok\n"
                ));
            }
            ordinal += 3;
        }
    }
    let output = send_lane(&bytes, &["2", "3"]);
    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), replies);
    assert_eq!(String::from_utf8(output.stderr).unwrap(), diagnostics);
}

/// A matching guest exception cannot hide a later failed job or an
/// explicit failure. A queued handler still preserves the original throw.
#[test]
fn rejection_beside_guest_error() {
    for mode in ["async-script", "async-module"] {
        let mut bytes = Vec::new();
        for code in [
            "Promise.resolve().then(() => { throw 1 }); throw new TypeError()",
            "let p = Promise.reject(2); Promise.resolve().then(() => p.catch(() => {})); throw new TypeError()",
            "Promise.resolve().then(() => print('Test262:AsyncTestFailure:assertion')); throw new TypeError()",
        ] {
            bytes.extend(frame(mode, &[code, "root.js", "default"]));
        }
        let output = send(&bytes);
        assert!(output.status.success());
        assert_eq!(output.stdout, b"unsupported\nthrow TypeError\nfailure\n");
        assert_eq!(output.stderr, b"request 1: unhandled promise rejection after throw TypeError\nrequest 3: failed async completion after throw TypeError\n");
    }
}

/// A prelude rejection cannot earn resolution or harness-error credit.
/// Early parsing still takes place before the prelude executes.
#[test]
fn helper_rejection_and_error_phases() {
    let mut bytes = Vec::new();
    for code in [
        "/*",
        "import {item} from './dep.js';",
        "throw new Test262Error()",
    ] {
        bytes.extend(frame(
            "module",
            &[
                code,
                "root.js",
                "default",
                "./dep.js",
                "/*",
                "harness/helper.js",
                "function Test262Error(){}; Promise.reject(1);",
            ],
        ));
    }
    let output = send(&bytes);
    assert!(output.status.success());
    assert_eq!(
        output.stdout,
        b"parse SyntaxError\nunsupported\nunsupported\n"
    );
    assert_eq!(output.stderr, b"request 2: unhandled promise rejection after resolution SyntaxError\nrequest 3: unhandled promise rejection after throw Test262Error\n");
}

/// Parallel diagnostics must name the same global request as serial
/// diagnostics. A missing completion remains a failure on every worker.
#[test]
fn global_request_ordinals() {
    let requests = frame("async-script", &["1;", "a.js", "default"]).repeat(2);
    let output = send_lane(&requests, &["3", "4"]);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"failure\nfailure\n");
    assert_eq!(
        output.stderr,
        b"request 3: missing async completion\nrequest 7: missing async completion\n"
    );
    for invalid in [["0", "1"], ["2", "1"], ["1", "0"], ["-1", "4"]] {
        assert!(!send_lane(&[], &invalid).status.success());
    }
    assert!(!send_lane(&[], &["2"]).status.success());
}

/// Ordinary script success, an unverified pass signal and inconsistent
/// completion state must never become an A+ success.
#[test]
fn promise_completion() {
    for source in [
        "1;",
        "function stepPromiseTest() { return 'pass'; }",
        "let completed = false, failed = false, timers = []; function stepPromiseTest() { return 'pass'; }",
        "let completed = true, failed = true, timers = []; function stepPromiseTest() { return 'pass'; }",
    ] {
        assert_ne!(request("promises", source), "ok promises\n");
    }
}

/// Reactions must run before the first timer, between timers and after
/// the final hook. A late failure invalidates a tentative pass.
#[test]
fn reaction_order() {
    let source = "
        let failed = false, completed = false, timers = [], stage = 0;
        Promise.resolve(1).then(function(n) { stage = n });
        function stepPromiseTest() {
            if (stage === 1) {
                stage = 0;
                Promise.resolve(2).then(function(n) { stage = n });
                return 'pending';
            }
            completed = stage === 2;
            return 'pass';
        }";
    assert_eq!(request("promises", source), "ok promises\n");
    let late = "
        let failed = false, completed = true, timers = [];
        function stepPromiseTest() {
            Promise.resolve(1).then(function() { failed = true });
            return 'pass';
        }";
    assert_eq!(request("promises", late), "failure\n");
}

/// Precedence, operators, literal values and child order are observable.
/// Optional grouping, comments, semicolons and equivalent spelling are not.
#[test]
fn parse_comparison() {
    let parse = |code| {
        let reply = request("parse-script", code);
        assert!(reply.starts_with("ok "), "{code}: {reply}");
        reply
    };
    let baseline = parse("1 + 2 * 3");
    assert_eq!(baseline, parse("(1) + /*...*/ ((2.0) * 3);"));
    assert_eq!(parse("'a'"), parse(r#""\x61""#));
    for code in ["(1 + 2) * 3", "1 + 2 / 3", "1 + 2 * 4", "1 + 3 * 2"] {
        assert_ne!(baseline, parse(code));
    }
    assert_ne!(parse("1 - (2 - 3)"), parse("1 - 2 - 3"));
    assert_ne!(parse(r"'\uD800'"), parse(r"'\uD801'"));
    assert_eq!(parse("x,y,z"), parse("(x,y),z"));
    assert_ne!(parse("x,y,z"), parse("x,(y,z)"));
    assert_ne!(parse("f((x,y,z))"), parse("f((x,y),z)"));
    assert_ne!(parse("x"), parse("y"));
    assert_eq!(parse("({x: 3})"), parse("({'x': 3})"));
    assert_eq!(parse("({1.0: 3})"), parse("({'1': 3})"));
    assert_ne!(parse("({1.0: 3})"), parse("({'1.0': 3})"));
    assert_ne!(parse("({x: 3})"), parse("({y: 3})"));
    assert_ne!(parse("({x: 3})"), parse("({[x]: 3})"));
    let accessor = parse("class C { accessor x = 5; }");
    assert_eq!(accessor, parse("class C { accessor 'x' = 5; }"));
    assert_eq!(
        parse("class C { accessor 1.0; }"),
        parse("class C { accessor '1'; }")
    );
    assert_ne!(accessor, parse("class C { accessor [x] = 5; }"));
    assert_ne!(accessor, parse("class C { x = 5; }"));
    assert_ne!(accessor, parse("class C { static accessor x = 5; }"));
    assert_ne!(accessor, parse("class C { accessor x = '5'; }"));
    let setter = parse("({__proto__: null})");
    assert_eq!(setter, parse("({'__proto__': null})"));
    assert_ne!(setter, parse("({['__proto__']: null})"));
    assert_ne!(setter, parse("({__proto__})"));
    assert_ne!(setter, parse("({set __proto__(p) {}})"));
    assert_ne!(parse("x.y"), parse("x[y]"));
    assert_ne!(parse("x?.y.z"), parse("(x?.y).z"));
    assert_ne!(parse("new f()"), parse("f()"));
    assert_ne!(parse("'use strict'"), parse("('use strict')"));
    assert_eq!(request("parse-script", "/*"), "parse SyntaxError\n");
}

/// Embedded newlines and invalid UTF-8 must not move a request boundary.
#[test]
fn consecutive_requests() {
    let output = send(b"\x09\0\0\0json 2\n\n\xff\x09\0\0\0greeting\n");
    assert!(output.status.success());
    assert_eq!(output.stdout, b"throw SyntaxError\nhello world\n");
}

/// Only an actual JSON rejection produces a runtime syntax error.
/// The bytes are data, never JavaScript source.
#[test]
fn json() {
    assert_eq!(request("json", r#"{"x":[1,"\uD800"]}"#), "ok\n");
    for input in ["", "[1,]", "0; throw 1"] {
        assert_eq!(request("json", input), "throw SyntaxError\n");
    }
}

/// A partial header, missing payload or oversized frame is a transport error.
#[test]
fn broken_requests() {
    for frame in [b"\0".as_slice(), b"\x01\0\0\0", b"\xff\xff\xff\xff"] {
        let output = send(frame);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
    }
}

/// Invalid part lengths or arities cannot yield guest-language verdicts.
#[test]
fn invalid_parts() {
    for payload in [
        "json 1\n",
        "json 0\nX",
        "json +1\nX",
        "json 18446744073709551616\n",
        "json 0",
        "greeting 0\n",
        "script 0 0 0 0\n",
        "unknown\n",
    ] {
        let mut frame = u32::try_from(payload.len()).unwrap().to_le_bytes().to_vec();
        frame.extend_from_slice(payload.as_bytes());
        let output = send(&frame);
        assert!(!output.status.success(), "{payload}");
        assert!(output.stdout.is_empty(), "{payload}");
    }
}

/// An async module must settle successfully, even if the guest has
/// already signaled success. Async tests also need a completion signal.
#[test]
fn module_completion() {
    let completed = "print('Test262:AsyncTestComplete');";
    for mode in ["module", "async-module"] {
        let evaluate = |source| request_parts(mode, &[source, "m.js", "default"]);
        let subject = format!("await 42; {completed}");
        assert_eq!(evaluate(&subject), "ok\n");
        let pending = format!("{completed} await new Promise(() => {{}});");
        let output = send(&frame(mode, &[&pending, "m.js", "default"]));
        assert!(output.status.success());
        assert_eq!(output.stdout, b"failure\n");
        assert!(String::from_utf8_lossy(&output.stderr).contains("missing module completion"));
        let rejected = format!("{completed} await Promise.reject(new RangeError());");
        assert_eq!(evaluate(&rejected), "throw RangeError\n");
    }
    let source = ["await 1;", "m.js", "default"];
    assert_eq!(request_parts("module", &source), "ok\n");
    assert_eq!(request_parts("async-module", &source), "failure\n");
    let failed = "print('Test262:AsyncTestFailure:bad'); await 42; throw new RangeError();";
    assert_eq!(
        request_parts("async-module", &[failed, "m.js", "default"]),
        "failure\n"
    );
    assert_eq!(raw("new Promise(() => {});"), "ok\n");
}

/// The root's ready jobs advance in FIFO order after linking, and a
/// rejection after resumption keeps its runtime phase and original value.
#[test]
fn module_job_order() {
    let source = "
        import {trace} from './dep.js';
        Promise.resolve().then(() => trace.push('before'));
        await 1;
        trace.push('middle');
        Promise.resolve().then(() => trace.push('after'));
        await 2;
        if (trace.join('|') !== 'dep|before|middle|after') throw new Error();
        print('Test262:AsyncTestComplete');";
    let parts = [
        source,
        "root.js",
        "default",
        "./dep.js",
        "export const trace = ['dep'];",
    ];
    assert_eq!(request_parts("async-module", &parts), "ok\n");
    let thrown = "await 0; throw new Test262Error();";
    assert_eq!(
        request_parts(
            "module",
            &[
                thrown,
                "root.js",
                "default",
                "harness/e.js",
                "function Test262Error() {}"
            ]
        ),
        "throw Test262Error\n"
    );
}

/// Only the exact evaluation promise supplies a module's runtime error.
/// A second rejection of the same object is still a detached failure.
#[test]
fn rejected_evaluation_identity() {
    for mode in ["module", "async-module"] {
        let mut bytes = Vec::new();
        for body in [
            "await 0; throw reason;",
            "Promise.reject(reason); await 0; throw reason;",
            "await 0; Promise.resolve().then(() => { throw reason }); throw reason;",
            "let p = Promise.reject(reason); Promise.resolve().then(() => p.catch(() => {})); await 0; throw reason;",
            "await 0; Promise.reject(reason);",
        ] {
            let subject = format!(
                "const reason = new RangeError(); print('Test262:AsyncTestComplete'); {body}"
            );
            bytes.extend(frame(mode, &[&subject, "root.js", "default"]));
        }
        let output = send(&bytes);
        assert!(output.status.success());
        assert_eq!(
            output.stdout,
            b"throw RangeError\nunsupported\nunsupported\nthrow RangeError\nunsupported\n"
        );
        assert_eq!(output.stderr, b"request 2: unhandled promise rejection after throw RangeError\nrequest 3: unhandled promise rejection after throw RangeError\nrequest 5: unhandled promise rejection after ok\n");
    }
}

/// Jobs can change the prototype of the object already thrown. Capture
/// its original synchronous classification before advancing the queue.
#[test]
fn immediate_throw_precedes_job_mutation() {
    for mode in ["script", "module"] {
        let subject = "let reason = new TypeError();
            Promise.resolve().then(() => Object.setPrototypeOf(reason, RangeError.prototype));
            throw reason;";
        assert_eq!(
            request_parts(mode, &[subject, "root.js", "default"]),
            "throw TypeError\n"
        );
    }
}

/// A granted import cannot hide a failed assertion in its dependency.
/// Draining the same queue lets a later handler settle before observation.
#[test]
fn dynamic_fixture_rejection() {
    for mode in ["script", "module"] {
        let mut bytes = Vec::new();
        for dependency in [
            "Promise.reject(4); export const value = 1;",
            "let p = Promise.reject(4); Promise.resolve().then(() => p.catch(() => {})); export const value = 1;",
        ] {
            bytes.extend(frame(
                mode,
                &[
                    "import('./dep.js');",
                    "root.js",
                    "default",
                    "./dep.js",
                    dependency,
                ],
            ));
        }
        let output = send(&bytes);
        assert!(output.status.success());
        assert_eq!(output.stdout, b"unsupported\nok\n");
        assert_eq!(
            output.stderr,
            b"request 1: unhandled promise rejection after ok\n"
        );
    }
}

/// A request can run concurrent services only with a host grant. Worker
/// exceptions never satisfy a parent negative, even after leaving.
#[test]
fn agent_grant_is_local() {
    let source = "$262.agent.start('$262.agent.leaving()')";
    let grant = |code: &str| {
        request_parts(
            "script",
            &[code, "a.js", "default", "harness/atomicsHelper.js", ""],
        )
    };
    assert_eq!(grant(source), "ok\n");
    assert_eq!(raw(source), "unsupported\n");
    assert_eq!(
        grant("$262.agent.start('$262.agent.leaving(); throw new TypeError()')"),
        "failure\n",
    );
    for (reaction, expected) in [("", "failure\n"), (".catch(() => {})", "throw TypeError\n")] {
        let source = format!(
            "$262.agent.start('Promise.reject(7){reaction}; $262.agent.leaving()'); throw new TypeError()"
        );
        assert_eq!(grant(&source), expected);
    }
}

/// Synchronous suspension is independent of the grant to spawn workers.
#[test]
fn blocking_permission() {
    let wait =
        "if (Atomics.wait(new Int32Array(new SharedArrayBuffer(4)),0,0,2) !== 'timed-out') throw 1";
    assert_eq!(request_parts("script", &[wait, "x.js", "true"]), "ok\n");
    assert_eq!(
        request_parts("script", &[wait, "x.js", "false"]),
        "throw TypeError\n"
    );
    assert_eq!(
        request_parts(
            "script",
            &[wait, "x.js", "false", "harness/atomicsHelper.js", ""]
        ),
        "throw TypeError\n"
    );
    assert_eq!(
        request_parts("script", &["$262.agent.start('')", "x.js", "true"]),
        "unsupported\n"
    );
}

/// A granted parent must service timers before checking an abrupt completion.
/// A detached failure and a late handler have opposite effects on credit.
#[test]
fn agent_parent_finishes_jobs() {
    let mut bytes = Vec::new();
    for code in [
        "setTimeout(() => { Promise.reject(9) }, 1); throw new TypeError()",
        "const p = Promise.reject(8); setTimeout(() => { p.catch(() => {}) }, 1); throw new TypeError()",
        "setTimeout(() => { Promise.reject(7) }, 1);",
    ] {
        let source = format!("$262.agent.start('$262.agent.leaving()'); {code}");
        bytes.extend(frame(
            "script",
            &[&source, "a.js", "default", "harness/atomicsHelper.js", ""],
        ));
    }
    let output = send(&bytes);
    assert!(output.status.success());
    assert_eq!(
        output.stdout,
        b"unsupported\nthrow TypeError\nunsupported\n"
    );
    assert_eq!(
        output.stderr,
        b"request 1: unhandled promise rejection after throw TypeError\nrequest 3: unhandled promise rejection after ok\n"
    );
}

/// Fixture jobs require the live registry. A suspended agent needs a
/// different executor. A conflicting grant cannot supply a negative error.
#[test]
fn fixtures_decline_suspended_agents() {
    let mut bytes = Vec::new();
    let mut expected = String::new();
    for mode in ["script", "async-script", "module", "async-module"] {
        for source in ["/*", "throw new RangeError()"] {
            let mut fields = vec![source, "root.js", "true", "./dep.js", "export default 1"];
            bytes.extend(frame(mode, &fields));
            fields[2] = "false";
            fields.extend(["harness/atomicsHelper.js", ""]);
            bytes.extend(frame(mode, &fields));
            expected.push_str("unsupported\nunsupported\n");
        }
    }
    bytes.extend(frame(
        "module",
        &[
            "import n from './dep.js'; if (n !== 1) throw 0",
            "root.js",
            "false",
            "./dep.js",
            "export default 1",
        ],
    ));
    expected.push_str("ok\n");
    let output = send(&bytes);
    assert!(output.status.success());
    assert_eq!(output.stdout, expected.as_bytes());
    assert!(output.stderr.is_empty());
}

/// A missing broadcast surfaces at join. Report the actual parent outcome
/// while refusing credit, without exposing the thrown message or a stale grant.
#[test]
fn join_failure_retains_parent_completion() {
    let mut bytes = Vec::new();
    for end in ["", "throw new RangeError('private detail');"] {
        let source = format!(
            "$262.agent.start('$262.agent.receiveBroadcast(() => $262.agent.leaving())'); {end}"
        );
        bytes.extend(frame(
            "script",
            &[
                &source,
                "root.js",
                "default",
                "harness/atomicsHelper.js",
                "",
            ],
        ));
    }
    bytes.extend(frame(
        "script",
        &["throw new TypeError();", "root.js", "default"],
    ));
    let output = send(&bytes);
    assert!(output.status.success());
    assert_eq!(output.stdout, b"failure\nfailure\nthrow TypeError\n");
    assert_eq!(
        output.stderr,
        b"request 1: agent never received broadcast after ok\n\
          request 2: agent never received broadcast after throw RangeError\n"
    );
}
