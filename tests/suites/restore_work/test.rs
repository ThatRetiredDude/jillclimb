//! Bound restore work for valid snapshots independently of guest fuel.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use jillclimb::{
    CompileOptions, ExtensionHost, Goal, Host, ModuleKey, ModuleLoader, ModuleRequest,
    ModuleResolution, ModuleSlot, Policy, Realm, Resource, Value, compile,
};
use jillclimb_host::run;
use jillclimb_snapshot_examples::{Encoding, Output};

macro_rules! storage {
    (VerificationSlots, verification_slots, $element:ty) => {
        type VerificationSlots = Vec<$element>;
        async fn verification_slots(
            &self,
            count: usize,
        ) -> Result<Self::VerificationSlots, Self::Error> {
            self.analyses.fetch_add(1, Relaxed);
            jillclimb_host::storage(count)
        }
    };
    (PatternBuffer, regexp_pattern, $element:ty) => {
        type PatternBuffer = Vec<$element>;
        async fn regexp_pattern(&self, count: usize) -> Result<Self::PatternBuffer, Self::Error> {
            self.patterns.fetch_add(1, Relaxed);
            jillclimb_host::storage(count)
        }
    };
    ($buffer:ident, $request:ident, $element:ty) => {
        jillclimb_host::implement_storage!($buffer, $request, $element);
    };
}

#[derive(Default)]
struct Meter {
    checks: AtomicUsize,
    analyses: AtomicUsize,
    patterns: AtomicUsize,
}

impl Host for Meter {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.checks.fetch_add(1, Relaxed);
        false
    }
}

impl ExtensionHost for Meter {}

jillclimb_host::implement_storage!(Meter => storage);

impl ModuleLoader for Meter {
    type Error = TryReserveError;
    type ModuleBuffer = Vec<ModuleSlot>;

    async fn module_buffer(&self, count: usize) -> Result<Self::ModuleBuffer, Self::Error> {
        jillclimb_host::storage(count)
    }

    async fn resolve(
        &self,
        _: ModuleKey,
        _: ModuleRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        panic!("unexpected dependency")
    }
}

#[derive(Debug)]
struct Work {
    checks: usize,
    analyses: usize,
    patterns: usize,
}

fn measure(goal: Goal, source: &str, check: &str) -> Work {
    measure_after(None, goal, source, check)
}

fn measure_after(first: Option<&str>, goal: Goal, source: &str, check: &str) -> Work {
    let host = Meter::default();
    let policy = Policy::permissive();
    let realm = Realm::new(&host, &policy);
    if let Some(first) = first {
        let prelude = run(compile(&host, first, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&prelude)).unwrap();
    }
    let code = run(compile(
        &host,
        source,
        CompileOptions {
            goal,
            strict: false,
        },
        &policy,
    ))
    .unwrap();
    if goal == Goal::Module {
        run(realm.execute_module(ModuleKey(0), &[code], &host)).unwrap();
    } else {
        run(realm.execute(&code)).unwrap();
    }
    let mut original = Output::new(Encoding::Fixed);
    let saved = realm.snapshot(&mut original).unwrap();
    host.checks.store(0, Relaxed);
    host.analyses.store(0, Relaxed);
    host.patterns.store(0, Relaxed);
    let copy = run(Realm::restore(
        &host,
        &policy,
        &saved,
        &mut original.input(),
    ))
    .unwrap();
    let work = Work {
        checks: host.checks.load(Relaxed),
        analyses: host.analyses.load(Relaxed),
        patterns: host.patterns.load(Relaxed),
    };
    assert_eq!(
        copy.used(Resource::Fuel).unwrap(),
        saved.budget().used(Resource::Fuel)
    );
    let mut output = Output::new(Encoding::Fixed);
    copy.snapshot(&mut output).unwrap();
    assert_eq!(output.bytes(), original.bytes());
    let confirm = run(compile(&host, check, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(run(copy.execute(&confirm)).unwrap(), Value::Boolean(true));
    work
}

// Remove the common cost of restoring the intrinsics. Doubling the
// guest input allows some index growth but not a triangular walk.
fn growth(size: usize, run_case: impl Fn(usize) -> Work) {
    let [base, small, large] = [0, size, 2 * size].map(|n| run_case(n).checks);
    assert!(
        2 * (large - base) <= 5 * (small - base),
        "base: {base}, small: {small}, large: {large}"
    );
}

/// Parsing a shared primitive once must not merge the frozen wrappers.
#[test]
fn shared_raw_json() {
    let setup = |n| {
        measure(
            Goal::Script,
            &format!(
                r#"const digit = JSON.rawJSON('7'); const text = '"' + 'x'.repeat(4096) + '"';
           const raw = Array.from({{length: {n}}}, () => JSON.rawJSON(text));"#
            ),
            "digit.rawJSON === '7' && raw[0] !== raw[1] && raw.every(r => JSON.isRawJSON(r) && Object.isFrozen(r) && r.rawJSON === text)",
        )
    };
    let pair = setup(2);
    let many = setup(64);
    assert!(many.checks < pair.checks + 64 * 512, "{pair:?}, {many:?}");
}

/// Flags distinguish syntax, but object identity does not. Retain
/// each independent lastIndex across revalidation.
#[test]
fn shared_patterns() {
    let setup = |n| {
        measure(
            Goal::Script,
            &format!(
                r#"const pattern = "x".repeat(1024);
           const rs = Array.from({{length: {n}}}, (_, i) => new RegExp(pattern, i % 2 ? "g" : "i"));
           rs[0].lastIndex = 42;"#
            ),
            r#"rs[0].lastIndex === 42 && rs[1].lastIndex === 0 && rs[1].global && rs[0].ignoreCase"#,
        )
    };
    let pair = setup(2);
    let many = setup(64);
    assert_eq!(pair.patterns, 2);
    assert_eq!(many.patterns, pair.patterns, "{pair:?}, {many:?}");
    assert!(many.checks < pair.checks + 64 * 512, "{pair:?}, {many:?}");
}

/// An early break leaves the rest of the ordered pending list in the heap.
#[test]
fn unfinished_enumeration() {
    growth(256, |n| {
        measure(
            Goal::Script,
            &format!(
                "const obj = Object.create(null);
         for (let i = 0; i < {n}; i++) obj['key' + i] = i;
         let first; for (const k in obj) {{ first = k; break; }}"
            ),
            "first === Object.keys(obj)[0]",
        )
    });
}

/// Equal text at different template sites still gives distinct arrays.
#[test]
fn template_sites() {
    growth(256, |n| {
        measure(
            Goal::Script,
            &format!(
                "const seen = new Set(); function tag(s) {{ seen.add(s); }} {}",
                "tag`x`;".repeat(n)
            ),
            &format!("seen.size === {n}"),
        )
    });
}

/// Repeated stamps use distinct private names on the same receiver.
#[test]
fn private_members() {
    growth(256, |n| {
        measure(
            Goal::Script,
            &format!(
                "const obj = {{}};
         class Base {{ constructor() {{ return obj; }} }}
         let last;
         for (let i = 0; i < {n}; i++) {{
           last = class extends Base {{ #x = i; static read(o) {{ return o.#x; }} }};
           new last();
         }}"
            ),
            &format!("!last || last.read(obj) === {n} - 1"),
        )
    });
}

/// Pre-interning keys separates string storage from registration order.
#[test]
fn registered_symbols() {
    growth(256, |n| {
        measure(
            Goal::Script,
            &format!(
                "const keys = Array.from({{length: {n}}}, (_, i) => 'name' + i);
         const symbols = keys.map(k => Symbol.for(k));"
            ),
            "keys.every((k, i) => Symbol.for(k) === symbols[i])",
        )
    });
}

/// Fixed-width names with a long common prefix exercise decoded-name
/// lookups, not growth in the size of each individual name.
#[test]
fn distinct_captures() {
    growth(128, |n| {
        let mut pattern = String::new();
        for i in 0..n {
            pattern.push_str(&format!("(?<group{i:04}>)"));
        }
        measure(
            Goal::Script,
            &format!("const rx = new RegExp('{pattern}');"),
            &format!("Object.keys(rx.exec('').groups || {{}}).length === {n}"),
        )
    });
}

/// The local binding may follow all of its exported aliases.
#[test]
fn module_exports() {
    growth(128, |n| {
        let mut source = String::new();
        for i in 0..n {
            source.push_str(&format!("export {{ value as item{i:04} }};\n"));
        }
        source.push_str("const value = 42; globalThis.answer = value;");
        measure(Goal::Module, &source, "answer === 42")
    });
}

/// Each parked frame claims one owner and one lexical base.
#[test]
fn parked_owners() {
    growth(256, |n| {
        measure(
            Goal::Script,
            &format!(
                "function* g(i) {{ yield i; return i + 1; }}
         const generators = [];
         for (let i = 0; i < {n}; i++) {{ const it = g(i); it.next(); generators.push(it); }}"
            ),
            "generators.every((it, i) => it.next().value === i + 1)",
        )
    });
}

/// A dormant sibling in the same image must not be decoded again
/// for every generator that shares a suspension point.
#[test]
fn shared_bytecode() {
    let setup = |n| {
        measure(
            Goal::Script,
            &format!(
                "function unused(x) {{ {} return x; }}
         function* g() {{ let x = 42; yield; return x; }}
         const a = Array.from({{length: {n}}}, () => g()); a.forEach(it => it.next());",
                "x++;".repeat(128)
            ),
            "a.every(it => it.next().value === 42)",
        )
    };
    let one = setup(1);
    let many = setup(64);
    // One worklist for bytecode verification and one for all parked PCs.
    assert_eq!(one.analyses, 2);
    assert_eq!(many.analyses, one.analyses, "{one:?}, {many:?}");
    assert!(many.checks < one.checks + 64 * 512, "{one:?}, {many:?}");
}

/// Interleaved programs must not evict each other's analysis. The
/// suspension keeps a resolved reference to a binding in a with scope.
#[test]
fn interleaved_programs() {
    let first = format!(
        "function* g(o) {{ with(o) {{ {} x = yield 1; return x; }} }}",
        "x;".repeat(160)
    );
    let setup = |n| {
        measure_after(
            Some(&first),
            Goal::Script,
            &format!(
                "function* h() {{ yield 2; return 3; }}
                 const a = Array.from({{length: {n}}}, (_, i) => i % 2 ? h() : g({{x: 0}}));
                 a.forEach(it => it.next());"
            ),
            "a.every((it, i) => it.next(42).value === (i % 2 ? 3 : 42))",
        )
    };
    let two = setup(2);
    let many = setup(64);
    assert!(many.checks < two.checks + 64 * 512, "{two:?}, {many:?}");
    assert_eq!(many.analyses, two.analyses, "{two:?}, {many:?}");
}
