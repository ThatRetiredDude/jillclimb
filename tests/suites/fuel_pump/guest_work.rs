//! Bound guest-controlled work between opportunities for the host to intervene.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::task::Poll;

use jillclimb::{
    CompileOptions, ExtensionHost, FuelPump, FuelState, Host, Limit, Policy, PumpError, Realm,
    Request, Resource, Value, compile,
};
use jillclimb_host::{RealmSlot, poll, run};
use jillclimb_snapshot_examples::{Encoding, Output};

#[derive(Default)]
struct Metered {
    checks: AtomicUsize,
    pump: FuelPump<RealmSlot<FuelState>>,
}

impl Host for Metered {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.checks.fetch_add(1, Relaxed);
        false
    }

    fn refill(
        &self,
        request: Request,
    ) -> impl Future<Output = Result<NonZeroUsize, PumpError>> + Send {
        self.pump.refill(request)
    }
}

impl ExtensionHost for Metered {}

impl jillclimb::StringCompilationHost for Metered {
    type Compilation = jillclimb_host::ScriptGrant;

    fn string_compilation(&self) -> &Self::Compilation {
        Self::Compilation::select(true)
    }
}

jillclimb_host::implement_storage!(Metered; scripts);

/// A chain of forward edges costs only a constant number of visits per
/// object over the same heap with null prototypes. Neither costs guest fuel.
#[test]
fn restore_forward_prototypes() {
    const N: usize = 512;
    let host = Metered::default();
    let policy = Policy::default();
    let script = |s: &str| run(compile(&host, s, CompileOptions::default(), &policy)).unwrap();
    let [flat, chain] = [false, true].map(|linked| {
        let setup = script(&format!(
            "let first = {{}}, tail = first;
             for (let i = 0; i < {N}; ++i) {{
                 const next = {{}};
                 Object.setPrototypeOf(tail, {linked} ? next : null);
                 tail = next;
             }}
             tail.marker = 42;"
        ));
        let realm = Realm::new(&host, &policy);
        run(realm.execute(&setup)).unwrap();
        let mut out = Output::new(Encoding::Fixed);
        let saved = realm.snapshot(&mut out).unwrap();
        host.checks.store(0, Relaxed);
        let restored = run(Realm::restore(&host, &policy, &saved, &mut out.input())).unwrap();
        let checks = host.checks.load(Relaxed);
        assert_eq!(
            restored.used(Resource::Fuel).unwrap(),
            saved.budget().used(Resource::Fuel)
        );
        assert_eq!(
            run(restored.execute(&script("first.marker === 42"))).unwrap(),
            Value::Boolean(linked)
        );
        checks
    });
    assert!(chain <= flat + 8 * N, "flat: {flat}, chain: {chain}");
}

// Compare identical heaps so the meter covers the builtin, not setup. Count
// cancellation checks as well as grants: a single charge after a long scan
// must not pass just because the final fuel totals match.
fn resume(setup: &str, exercise: &str) -> usize {
    let host = Metered::default();
    let mut policy = Policy::default();
    let [setup, code] = [setup, exercise]
        .map(|source| run(compile(&host, source, CompileOptions::default(), &policy)).unwrap());
    let reference = Realm::new(&host, &policy);
    run(reference.execute(&setup)).unwrap();
    let mut out = Output::new(Encoding::Fixed);
    let saved = reference.snapshot(&mut out).unwrap();
    assert_eq!(run(reference.execute(&code)).unwrap(), Value::Boolean(true));
    policy.set(
        Resource::Fuel,
        Limit::Finite(saved.budget().used(Resource::Fuel)),
    );
    let limited = run(Realm::restore(&host, &policy, &saved, &mut out.input())).unwrap();
    let (outcome, largest) = refilled(&host, limited.execute(&code));
    assert_eq!(outcome.unwrap(), Value::Boolean(true));
    let mut expected = Output::new(Encoding::Fixed);
    let mut actual = Output::new(Encoding::Fixed);
    reference.snapshot(&mut expected).unwrap();
    limited.snapshot(&mut actual).unwrap();
    assert_eq!(actual.bytes(), expected.bytes());
    assert_eq!(
        limited.used(Resource::Fuel).unwrap(),
        reference.used(Resource::Fuel).unwrap()
    );
    largest
}

fn refilled<T>(host: &Metered, operation: impl Future<Output = T>) -> (T, usize) {
    let mut task = pin!(operation);
    let mut largest = 0;
    let mut peak = 0;
    let mut pauses = 0;
    loop {
        host.checks.store(0, Relaxed);
        let result = poll(task.as_mut());
        peak = peak.max(host.checks.load(Relaxed));
        if let Poll::Ready(done) = result {
            assert!(peak < 4096, "peak: {peak}, pauses: {pauses}");
            return (done, largest);
        }
        let ticket = host.pump.request().unwrap();
        let request = ticket.request();
        assert_eq!(request.resource, Resource::Fuel);
        largest = largest.max(request.minimum.get());
        ticket.grant(request.minimum).unwrap();
        pauses += 1;
    }
}

/// Repeated strings must park during both quoting passes without repeating
/// the property read or losing a surrogate pair or escape at a boundary.
#[test]
fn stringify_shared_strings() {
    resume(
        r#"let reads = 0;
           const word = "a".repeat(255) + "💡\n";
           const values = Array(128).fill(word);
           Object.defineProperty(values, 0, { get() { ++reads; return word; } });"#,
        r#"const result = JSON.stringify(values);
           result.length === 1 + 128 * 262 && reads === 1 &&
           result.endsWith('💡\\n"]')"#,
    );
}

/// Overlapping custom matches still run the getters exactly once, even
/// though only the first substitution contributes to the result.
#[test]
fn overlapping_replacements() {
    resume(
        r#"let calls = 0, reads = 0;
           const hit = {0: "x", length: 1, get index() { ++reads; return 0; }};
           const rx = /x/g;
           rx.exec = () => ++calls <= 64 ? hit : null;
           const template = "a".repeat(1024) + "$&";"#,
        r#""xy".replace(rx, template) === "a".repeat(1024) + "xy" &&
           calls === 65 && reads === 64"#,
    );
}

/// A pause inside a long literal or a failed name lookahead must not
/// repeat a named getter or lose its value, even on a discarded match.
#[test]
fn overlapping_named_getters() {
    resume(
        r#"let calls = 0, reads = 0;
           const groups = { get word() { return ++reads; } };
           const hit = {0: "x", length: 1, index: 0, groups};
           const rx = /x/g;
           rx.exec = () => ++calls <= 3 ? hit : null;
           const prefix = "a".repeat(4160), suffix = "$<" + "b".repeat(4700);
           const template = prefix + "$<word>$<word>" + suffix;
           const expected = prefix + "12" + suffix + "y";"#,
        r#""xy".replace(rx, template) === expected && calls === 4 && reads === 6"#,
    );
}

/// One match is enough to exhaust credit inside the named capture search.
/// The replay must publish the same final index and legacy match.
#[test]
fn missing_named_captures() {
    resume(
        &format!(
            r#"const rx = /(?<a>x){}/g;
                   const template = "$<missing>".repeat(512) + "$<a>";"#,
            "()".repeat(63)
        ),
        r#""xy".replace(rx, template) === "xy" && rx.lastIndex === 0 && RegExp.$1 === "x""#,
    );
}

/// Canonical duplicates collapse in request order. A park in the triangular
/// comparison loop must not reread or reconvert a locale.
#[test]
fn distinct_locales() {
    resume(
        r#"let reads = 0;
           const tags = Array.from({length: 64}, (_, i) => "en-x-" + i);
           tags.push({toString(){ ++reads; return "EN-x-0"; }});"#,
        r#"const names = Intl.getCanonicalLocales(tags);
           names.length === 64 && names[0] === "en-x-0" &&
           names[63] === "en-x-63" && reads === 1"#,
    );
}

/// Empty matches still scan the entire replacement on both passes.
/// Check that a park does not lose a match, a literal or a surrogate.
#[test]
fn empty_string_replacements() {
    resume(
        r#"const input = "x".repeat(128), template = "$&".repeat(256);"#,
        r#"input.replaceAll("", template) === input &&
           input.replaceAll("", template + "💡") === "💡x".repeat(128) + "💡""#,
    );
}

/// Merging sorted runs of equal values must park even while copying
/// the unopposed tail. Numeric order distinguishes the two zeroes.
#[test]
fn numeric_typed_sort() {
    resume(
        r#"const input = new Float64Array(1024).fill(7);
           input[0] = NaN; input[1] = 0; input[1023] = -0;
           function sorted(a) {
             return Object.is(a[0], -0) && Object.is(a[1], 0) &&
                    a[2] === 7 && a[1022] === 7 && Number.isNaN(a[1023]);
           }"#,
        r#"sorted(input.toSorted()) && Number.isNaN(input[0]) &&
           input.sort() === input && sorted(input)"#,
    );
}

/// Key capture and publication must not replay a getter across fuel waits.
#[test]
fn zip_keyed_publication() {
    resume(
        "let reads = 0;
         const source = {}, input = {get next() { ++reads; return null; }};
         for (let i = 0; i < 256; ++i) source['k' + i] = input;",
        "const helper = Iterator.zipKeyed(source); reads === 256",
    );
}

/// Doubling the number of inputs must not quadruple the work to capture
/// the keys and publish the helper. Don't count construction of the input.
#[test]
fn zip_keyed_growth() {
    let host = Metered::default();
    let policy = Policy::permissive();
    let compile = |s: &str| run(compile(&host, s, CompileOptions::default(), &policy)).unwrap();
    let code = compile("Iterator.zipKeyed(source)");
    let [small, large] = [384, 768].map(|n| {
        let setup = compile(&format!(
            "const source = {{}}, input = {{next() {{}}}};
             for (let i = 0; i < {n}; ++i) source['k' + i] = input;"
        ));
        let realm = Realm::new(&host, &policy);
        run(realm.execute(&setup)).unwrap();
        host.checks.store(0, Relaxed);
        assert!(matches!(
            run(realm.execute(&code)).unwrap(),
            Value::Object(_)
        ));
        host.checks.load(Relaxed)
    });
    assert!(2 * large <= 5 * small, "small: {small}, large: {large}");
}

/// A pause during duplicate or membership checks must not rerun the
/// trap, even if a duplicate or extra key invalidates the result.
#[test]
fn proxy_key_validation() {
    resume(
        r#"const keys = Array.from({length: 128}, (_, i) => "name" + i);
           const target = Object.preventExtensions(Object.fromEntries(keys.map(k => [k, 1])));
           let calls = 0, list = keys;
           const proxy = new Proxy(target, { ownKeys(){ ++calls; return list; } });
           function rejects(extra) {
             list = extra;
             try { Reflect.ownKeys(proxy); return false; }
             catch (e) { return e instanceof TypeError; }
           }"#,
        r#"Reflect.ownKeys(proxy)[127] === "name127" &&
           rejects(["a", "a"]) && rejects([...keys, keys[0]]) &&
           rejects([...keys, "extra"]) && calls === 4"#,
    );
}

/// Skipping hidden properties needs fuel even when no loop body runs.
/// A hidden own name still suppresses the inherited enumerable name.
#[test]
fn hidden_for_in() {
    resume(
        r#"const o = Object.create({name127: 0, visible: 1});
           for (let i = 0; i < 128; i++) Object.defineProperty(o, "name" + i, { value: i });"#,
        r#"let seen = ""; for (const k in o) seen += k; seen === "visible""#,
    );
}

/// Sizing and emitting guest source must park inside long strings.
/// Isolated surrogates force the alternate encoding for the whole source.
#[test]
fn guest_compilation() {
    resume(
        r#"const comment = "/*" + "x".repeat(12288) + "*/";
           const text = comment + "42";
           const body = comment + "return '💡\uD800' + x;";"#,
        r#"eval(text) === 42 && Function("x", body)(7) === "💡\uD8007""#,
    );
}

/// A second rendering fits the existing heap, but must still park inside
/// source conversion and interning. Preserve raw surrogate code units.
#[test]
fn function_source() {
    let largest = resume(
        r#"const body = "/*" + ("x".repeat(229) + "💡\uD800").repeat(1408) + "*/";
           const f = Function(body);
           const expected = "function anonymous(\n) {\n" + body + "\n}";
           f.toString();"#,
        "f.toString() === expected",
    );
    assert!(largest < 4096, "largest refill: {largest}");
}

/// Distinct proxy heads may share a long tail. Restoring the ready queue
/// must not follow that tail once for every entry, or dispatch any job.
#[test]
fn shared_reaction_tail() {
    const N: usize = 96;
    let host = Metered::default();
    let policy = Policy::default();
    let script = |s: &str| run(compile(&host, s, CompileOptions::default(), &policy)).unwrap();
    let [flat, deep] = [false, true].map(|nested| {
        let setup = script(&format!(
            "let resolve, calls = 0;
             const p = new Promise(r => {{ resolve = r; }});
             const plain = x => {{ calls += x; }};
             let handler = plain;
             for (let i = 0; i < {N}; i++) handler = new Proxy(handler, {{}});
             for (let i = 0; i < {N}; i++) p.then(new Proxy({nested} ? handler : plain, {{}}));
             resolve(1);"
        ));
        let realm = Realm::new(&host, &policy);
        run(realm.execute(&setup)).unwrap();
        let mut out = Output::new(Encoding::Fixed);
        let saved = realm.snapshot(&mut out).unwrap();
        host.checks.store(0, Relaxed);
        let copy = run(Realm::restore(&host, &policy, &saved, &mut out.input())).unwrap();
        let checks = host.checks.load(Relaxed);
        assert_eq!(
            copy.used(Resource::Fuel).unwrap(),
            saved.budget().used(Resource::Fuel)
        );
        assert_eq!(
            run(copy.execute(&script("calls === 0"))).unwrap(),
            Value::Boolean(true)
        );
        for _ in 0..N {
            assert!(run(copy.run_next_job()).unwrap());
        }
        assert!(!run(copy.run_next_job()).unwrap());
        assert_eq!(
            run(copy.execute(&script(&format!("calls === {N}")))).unwrap(),
            Value::Boolean(true)
        );
        checks
    });
    assert!(deep <= flat + 8 * N, "flat: {flat}, deep: {deep}");
}

/// Selecting the same nested callable for many jobs must not walk
/// an entire chain per reaction in one poll or run a handler early.
#[test]
fn shared_reaction_handler() {
    resume(
        r#"let resolve, calls = 0;
           const p = new Promise(r => { resolve = r; });
           let handler = x => { calls += x; };
           for (let i = 0; i < 96; i++) handler = new Proxy(handler, {});
           for (let i = 0; i < 96; i++) p.then(handler);"#,
        "resolve(1); calls === 0",
    );
}

/// Attaching a handler to an already settled promise goes through the
/// same resumable realm walk, without calling the handler synchronously.
#[test]
fn late_reaction_handler() {
    resume(
        r#"let calls = 0, handler = x => { calls += x; };
           const p = Promise.resolve(1);
           for (let i = 0; i < 4224; i++) handler = new Proxy(handler, {});"#,
        "p.then(handler); calls === 0",
    );
}

/// Options, transformed extensions and display names each reach the
/// variant parser without going through the primary language ID.
#[test]
fn nested_variants() {
    resume(
        r#"let reads = 0;
           const v = "abcde-" + Array.from({length: 96}, (_, i) => 10000 + i).reverse().join("-");
           const options = {get variants() { reads++; return v; }};
           const names = new Intl.DisplayNames("en", {type: "language"});"#,
        r#"const base = new Intl.Locale("en", options);
           const transformed = Intl.getCanonicalLocales("en-t-fr-" + v);
           reads === 1 && base.toString().startsWith("en-10000-") &&
           transformed[0].startsWith("en-t-fr-10000-") &&
           names.of("en-" + v).startsWith("en-10000-")"#,
    );
}

/// Both entry points must park inside a single tag, including before
/// rejecting a duplicate whose spelling differs only in case.
#[test]
fn locale_variants() {
    resume(
        r#"const tag = "en-abcde-" + Array.from({length: 128}, (_, i) => 10000 + i).join("-");
           const bad = tag + "-AbCdE";
           function rejects(f) {
             try { f(bad); return false; } catch (e) { return e instanceof RangeError; }
           }"#,
        r#"new Intl.Locale(tag).language === "en" &&
           Intl.getCanonicalLocales(tag).length === 1 &&
           rejects(t => new Intl.Locale(t)) && rejects(Intl.getCanonicalLocales)"#,
    );
}

// A single prepayment for the whole input can keep the check count low but
// still force the host to grant the entire scan before it can make progress.
fn resume_bounded(setup: &str, exercise: &str) {
    let largest = resume(setup, exercise);
    assert!(largest < 4096, "largest refill: {largest}");
}

/// Escape decoding, property names and reviver source tokens may each
/// span many refills. Duplicate keys must still use the last source.
#[test]
fn json_strings() {
    resume_bounded(
        r#"const name = 'k'.repeat(8192), token = '"' + '💡\\n'.repeat(2048) + '\\ud800"';
           const json = '{"' + name + '":1,"' + name + '":' + token + '}';
           let reads = 0, visits = 0;"#,
        r#"const obj = JSON.parse({toString(){ ++reads; return json; }}, (k, v, ctx) => {
               ++visits;
               if (k && (k !== name || ctx.source !== token)) throw 1;
               return v;
           });
           reads === 1 && visits === 2 && obj[name].length === 6145 &&
           obj[name].charCodeAt(6144) === 0xd800"#,
    );
}

/// A reviver sees only the last value of a repeated name. Looking up the
/// first property's original spelling can cross the entire duplicate chain.
#[test]
fn json_reviver_records() {
    resume_bounded(
        r#"const text = '{"first":1e+0,' + '"other":0,'.repeat(4096) + '"other":-0}';
           let visits = '';"#,
        r#"const value = JSON.parse(text, (k, v, ctx) => {
               visits += k + ':' + (ctx.source ?? '') + ';';
               return v;
           });
           visits === 'first:1e+0;other:-0;:;' && value.first === 1 && Object.is(value.other, -0)"#,
    );
}

/// Neither the coefficient nor its signed exponent fits a single step.
/// Rounding and the sign of underflow survive a pause in the token.
#[test]
fn json_numbers() {
    resume_bounded(
        r#"const zeros = '0'.repeat(8192), n = '-12345.' + zeros + 'e-' + zeros + '2';
           const tiny = '-1e-' + '9'.repeat(8192);"#,
        "JSON.parse(n) === -123.45 && Object.is(JSON.parse(tiny), -0)",
    );
}

/// The parent stack, array indexes and the unpublished heap must survive
/// refills even when every individual token is short.
#[test]
fn json_containers() {
    resume_bounded(
        r#"const rows = '['.repeat(1536) + '0' + ']'.repeat(1536);
           const list = '[0,' + 'null,'.repeat(1536) + 'true]';"#,
        r#"const a = JSON.parse(list);
           a.length === 1538 && a[0] === 0 && a[1536] === null && a[1537] &&
           JSON.parse(rows).length === 1"#,
    );
}

/// A syntax error near EOF still reports the original byte offset, and
/// cannot leak a partial value or invoke a reviver.
#[test]
fn json_syntax() {
    resume_bounded(
        r#"const bad = ' '.repeat(8192) + '"💡\ud800"x';
           let visits = 0, rejected = false;"#,
        r#"try { JSON.parse(bad, () => { ++visits; }); }
           catch (e) { rejected = e instanceof SyntaxError && e.message === 'invalid JSON at byte 8201'; }
           rejected && visits === 0 && JSON.parse("42") === 42"#,
    );
}

/// The raw primitive grammar shares token scanning but excludes padding.
#[test]
fn json_raw_primitive() {
    resume_bounded(
        r#"const text = '"' + '\\u0041'.repeat(2048) + '"';"#,
        "JSON.rawJSON(text).rawJSON === text",
    );
}

fn decode_bytes(bytes: &[u8], valid: bool) {
    let host = Metered::default();
    let mut policy = Policy::default();
    let reference = Realm::new(&host, &policy);
    run(reference.parse_json(b"null")).unwrap();
    let mut output = Output::new(Encoding::Fixed);
    let saved = reference.snapshot(&mut output).unwrap();
    policy.set(
        Resource::Fuel,
        Limit::Finite(saved.budget().used(Resource::Fuel)),
    );
    let limited = run(Realm::restore(&host, &policy, &saved, &mut output.input())).unwrap();
    let expected = run(reference.parse_json(bytes));
    let (actual, largest) = refilled(&host, limited.parse_json(bytes));
    match (expected, actual) {
        (Ok(Value::String(a)), Ok(Value::String(b))) if valid => {
            assert_eq!(a, b);
            limited
                .with_string(b, |text| {
                    let string = String::from_utf16(text).unwrap();
                    assert_eq!(format!(r#""{string}""#).as_bytes(), bytes);
                })
                .unwrap();
        }
        (
            Err(jillclimb::ExecutionError::Exception(a)),
            Err(jillclimb::ExecutionError::Exception(b)),
        ) if !valid => {
            assert_eq!(a, b);
            assert_eq!(
                limited.error_kind(b).unwrap(),
                Some(jillclimb::ErrorKind::Syntax)
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        limited.used(Resource::Fuel).unwrap(),
        reference.used(Resource::Fuel).unwrap()
    );
    assert!(largest <= 512, "largest refill: {largest}");
}

/// A four-byte UTF-8 scalar starting at byte 255 must not be split or
/// replaced while decoding the host API's input under small grants.
#[test]
fn json_utf8() {
    let input = format!("\"{}{}\"", "a".repeat(254), "💡".repeat(2048));
    decode_bytes(input.as_bytes(), true);
}

/// Malformed host data after a long prefix must not require a grant
/// for the entire string or treat an incomplete scalar as valid.
#[test]
fn json_truncated_utf8() {
    let mut input = vec![b' '; 8192];
    input.extend([0xf0, 0x9f, 0x92]);
    decode_bytes(&input, false);
}

/// Park even when trimming consumes the entire input or retains a long shared slice.
#[test]
fn string_trim() {
    resume_bounded(
        r#"const spaces = "\uFEFF ".repeat(4096), middle = "z".repeat(8192);
           const text = spaces + middle + spaces;"#,
        r#"spaces.trim() === "" && text.trimStart().length === 16384 &&
           text.trimEnd().length === 16384 && text.trim() === middle"#,
    );
}

/// Unchanged strings still pay for the scan; lookahead and expansions survive waits.
#[test]
fn string_case() {
    resume_bounded(
        r#"const unchanged = "a".repeat(8192), accents = "\u0301".repeat(8192);
           const word = "AΣ" + accents, expected = "aς" + accents;
           const sharp = "ß".repeat(4096);"#,
        r#"unchanged.toLowerCase() === unchanged && word.toLowerCase() === expected &&
           sharp.toUpperCase().length === 8192"#,
    );
}

/// Contextual casing must not repeat user code while peeking ahead or writing.
#[test]
fn string_locale_case() {
    resume_bounded(
        r#"let calls = 0;
           const locales = {length: 1, get 0(){ ++calls; return "tr"; }};
           const marks = "\u0323".repeat(8192);
           const input = "I" + marks + "\u0307", expected = "i" + marks;"#,
        r#"input.toLocaleLowerCase(locales) === expected && calls === 1 &&
           expected.toLocaleUpperCase("tr").charAt(0) === "İ""#,
    );
}

/// A late lone surrogate must fail validation even after many valid pairs.
#[test]
fn string_is_well_formed() {
    resume_bounded(
        r#"const pairs = "💡".repeat(8192), broken = pairs + "\ud800";"#,
        "pairs.isWellFormed() && !broken.isWellFormed()",
    );
}

/// Repair only unmatched surrogates, including adjacent to chunk boundaries.
#[test]
fn string_to_well_formed() {
    resume_bounded(
        r#"const part = "x".repeat(255) + "💡";
           const broken = (part + "\ud800").repeat(64);
           const fixed = (part + "\ufffd").repeat(64);"#,
        "broken.toWellFormed() === fixed && fixed.toWellFormed() === fixed",
    );
}

/// A tiny operand must not fund an arbitrarily long output in a single poll.
#[test]
fn string_repeat() {
    resume_bounded(
        r#"const word = "💡!";"#,
        r#"const result = word.repeat(8192);
           result.length === 24576 && result.endsWith(word) && result === word.repeat(8192)"#,
    );
}

/// Padding may truncate a surrogate pair. A refill cannot repeat filler conversion.
#[test]
fn string_pad() {
    resume_bounded(
        r#"let calls = 0;
           const filler = { toString(){ ++calls; return "💡"; } };"#,
        r#"const left = "x".padStart(16384, filler), right = "x".padEnd(16384, filler);
           calls === 2 && left.endsWith("\ud83dx") && right.endsWith("\ud83d")"#,
    );
}

fn label_chain(count: usize) -> String {
    use std::fmt::Write;

    let mut text = String::new();
    for i in 0..count {
        write!(text, "l{i:04}:").unwrap();
    }
    text.push_str("42");
    format!("const labels = '{text}';")
}

/// Doubling distinct, nested labels must not quadruple the work of checking
/// enclosing statements for duplicates during guest compilation.
#[test]
fn eval_label_growth() {
    let host = Metered::default();
    let policy = Policy::default();
    let script = |s: &str| run(compile(&host, s, CompileOptions::default(), &policy)).unwrap();
    let code = script("eval(labels) === 42");
    let [small, large] = [256, 512].map(|n| {
        let realm = Realm::new(&host, &policy);
        run(realm.execute(&script(&label_chain(n)))).unwrap();
        let before = realm.used(Resource::ParseWork).unwrap();
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
        realm.used(Resource::ParseWork).unwrap() - before
    });
    assert!(2 * large <= 5 * small, "small: {small}, large: {large}");
}

/// Dynamic label resolution must park without restarting the parse or
/// changing the completion value, budget or snapshot.
#[test]
fn eval_label_refills() {
    resume(&label_chain(256), "eval(labels) === 42");
}

fn bound_chain(wrappers: usize, depth: usize) -> String {
    format!(
        "function Base() {{}}
         const item = new Base();
         let chain = Function.prototype, outer = Base;
         for (let i = 0; i < {depth}; ++i) chain = Object.create(chain);
         for (let i = 0; i < {wrappers}; ++i) {{
             outer = Function.prototype.bind.call(outer, null);
             Object.setPrototypeOf(outer, Object.create(chain));
         }}"
    )
}

/// Each bound function has its own prototype. The shared tail must not be
/// traversed again for every wrapper, even when adjacent prototypes differ.
#[test]
fn bound_instanceof_growth() {
    let host = Metered::default();
    let policy = Policy::default();
    let script = |s: &str| run(compile(&host, s, CompileOptions::default(), &policy)).unwrap();
    let code = script("item instanceof outer");
    let [small, large] = [96, 192].map(|n| {
        let setup = script(&bound_chain(n, n));
        let realm = Realm::new(&host, &policy);
        run(realm.execute(&setup)).unwrap();
        host.checks.store(0, Relaxed);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
        host.checks.load(Relaxed)
    });
    assert!(2 * large <= 5 * small, "small: {small}, large: {large}");
}

/// Both entry points must yield within the first long prototype walk, not
/// just between wrappers or after the full operation has been charged.
#[test]
fn bound_instanceof_refill() {
    let largest = resume(
        &bound_chain(4, 4224),
        "item instanceof outer && Function.prototype[Symbol.hasInstance].call(outer, item)",
    );
    assert!(largest < 4096, "largest refill: {largest}");
}

/// A getter or proxy in a shared chain sees each receiver and can change the
/// next lookup. No cached answer may cross a call, even when resuming.
#[test]
fn bound_instanceof_effects() {
    resume(
        r#"const base = function(){}, inner = base.bind(null);
           const middle = inner.bind(null), outer = middle.bind(null);
           const reads = [];
           const proxy = new Proxy({}, {get(t, k, r) {
             reads.push(r);
             return undefined;
           }});
           const shared = {};
           Object.defineProperty(middle, Symbol.hasInstance, {get() {
             reads.push(this);
             Object.setPrototypeOf(shared, proxy);
             return undefined;
           }});
           Object.setPrototypeOf(inner, shared);
           Object.setPrototypeOf(outer, shared);
           Object.defineProperty(base, Symbol.hasInstance, {value(x) {
             reads.push(this);
             return x === 42;
           }});"#,
        "42 instanceof outer && reads.length === 3 &&
         reads[0] === middle && reads[1] === inner && reads[2] === base",
    );
}

/// An arrow can inherit "prototype". A funded @@hasInstance walk must
/// not be followed by a synchronous walk down the same chain.
#[test]
fn bound_instanceof_inherited_prototype() {
    resume(
        r#"const target = () => {}, outer = target.bind(null);
           const proto = {}, item = Object.create(proto);
           let chain = {prototype: proto};
           for (let i = 0; i < 4224; ++i) chain = Object.create(chain);
           Object.setPrototypeOf(target, chain);"#,
        "item instanceof outer",
    );
}

/// A wide mapped invocation must pause within object publication without
/// linking the earlier occurrence of a duplicate or rerunning the actuals.
#[test]
fn mapped_arguments() {
    let names: String = (0..128).map(|i| format!("arg{i:03},")).collect();
    resume(
        &format!(
            "let calls = 0; function f(x,{names}x) {{
            arguments[0] = 1; arguments[1] = 2; arguments[129] = 3;
            return x === 3 && arg000 === 2 && arg127 === 7;
        }}"
        ),
        &format!("f(++calls,{}7) && calls === 1", "7,".repeat(128)),
    );
}
