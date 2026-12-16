//! Bound guest-controlled work between opportunities for the host to intervene.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::num::NonZeroUsize;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::task::Poll;

use jillclimb_host::{RealmSlot, poll, run};
use jillclimb_interpreter::{
    CompileOptions, ExtensionHost, FuelPump, FuelState, Host, Limit, Policy, PumpError, Realm,
    Request, Resource, Value, compile,
};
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

jillclimb_host::implement_storage!(Metered);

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
fn resume(setup: &str, exercise: &str) {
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
    let mut task = pin!(limited.execute(&code));
    let mut peak = 0;
    let mut pauses = 0;
    loop {
        host.checks.store(0, Relaxed);
        let result = poll(task.as_mut());
        peak = peak.max(host.checks.load(Relaxed));
        if let Poll::Ready(done) = result {
            assert_eq!(done.unwrap(), Value::Boolean(true));
            break;
        }
        let ticket = host.pump.request().unwrap();
        let request = ticket.request();
        assert_eq!(request.resource, Resource::Fuel);
        ticket.grant(request.minimum).unwrap();
        pauses += 1;
    }
    let mut expected = Output::new(Encoding::Fixed);
    let mut actual = Output::new(Encoding::Fixed);
    reference.snapshot(&mut expected).unwrap();
    limited.snapshot(&mut actual).unwrap();
    assert_eq!(actual.bytes(), expected.bytes());
    assert_eq!(
        limited.used(Resource::Fuel).unwrap(),
        reference.used(Resource::Fuel).unwrap()
    );
    assert!(peak < 4096, "peak: {peak}, pauses: {pauses}");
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
