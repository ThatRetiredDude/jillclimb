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

/// Both bound chains have linear size: deleting each name prevents
/// repeated "bound " prefixes from making the stored text quadratic.
#[test]
fn shared_proxy_targets() {
    growth(128, |n| {
        measure(
            Goal::Script,
            &format!(
                "let ctor = function() {{ this.value = 42; }}, call = () => 7;
         for (let i = 0; i < {n}; i++) {{
           ctor = ctor.bind(null); delete ctor.name;
           call = call.bind(null); delete call.name;
         }}
         const handler = {{}}, proxies = [];
         for (let i = 0; i <= {n}; i++) {{
           proxies.push(new Proxy(ctor, handler), new Proxy(call, handler));
         }}"
            ),
            "new proxies[0]().value === 42 && proxies[1]() === 7 &&
         (() => { try { new proxies[1](); } catch (e) { return e instanceof TypeError; } })()",
        )
    });
}

/// Distinct segmenters and saved offsets can share a long first grapheme.
#[test]
fn shared_segment_boundaries() {
    growth(32, |n| {
        measure(
            Goal::Script,
            &format!(
                r#"const text = 'a' + '\u0301'.repeat(128 * {n}) + 'bc';
         const cursors = Array.from({{length: {n}}}, (_, i) => {{
           const parts = new Intl.Segmenter('en').segment(text);
           const it = parts[Symbol.iterator]();
           it.next();
           if (i % 2 === 0) it.next();
           return it;
         }});"#
            ),
            "cursors.every((it, i) => it.next().value.segment === (i % 2 ? 'b' : 'c'))",
        )
    });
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

/// Each computed key finishes another class before attaching the first
/// field of its own class. Restore must not rescan all nested fields.
#[test]
fn reentrant_class_fields() {
    growth(256, |n| {
        measure(
            Goal::Script,
            &format!(
                "function make(i) {{
                   return class {{
                     [(i && make(i - 1), 'first')] = i;
                     second = this.first + 1;
                   }};
                 }}
                 const Outer = make({n});"
            ),
            &format!("new Outer().second === {n} + 1"),
        )
    });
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

/// Key validation must preserve capture order, including a symbol, without
/// comparing every stored key with every preceding key.
#[test]
fn zip_keyed_restore() {
    growth(384, |n| {
        measure(
            Goal::Script,
            &format!(
                "let calls = 0;
                 const input = {{next() {{ return {{value: calls++}}; }}}};
                 const symbol = Symbol('k0'), source = {{[symbol]: input}};
                 for (let i = 0; i < {n}; ++i) source['k' + i] = input;
                 const helper = Iterator.zipKeyed(source);"
            ),
            &format!(
                "const row = helper.next().value;
                 row[symbol] === {n} && Object.keys(row).every((k, i) => k === 'k' + i && row[k] === i)"
            ),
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

/// Checking each receiver's method brand must not revisit the static
/// fields. Subtract the cost of restoring the class with no receivers.
#[test]
fn private_method_brands() {
    let receivers = |fields| {
        let mut source = String::from("class C { static #answer = 42;");
        for i in 0..fields {
            source.push_str(&format!("static #f{i};"));
        }
        source.push_str("#read() { return C.#answer; } read() { return this.#read(); } }");
        let work = |n| {
            measure(
                Goal::Script,
                &format!("{source} const a = Array.from({{length: {n}}}, () => new C());"),
                "a.every(o => o.read() === 42) && new C().read() === 42",
            )
            .checks
        };
        work(128) - work(0)
    };
    let narrow = receivers(0);
    let wide = receivers(256);
    assert!(wide < 2 * narrow, "narrow: {narrow}, wide: {wide}");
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

/// Restored parameter aliases must agree with the original formal in both
/// directions without a new prologue scan for each distinct binding.
#[test]
fn mapped_arguments() {
    growth(128, |n| {
        let names: String = (0..n).map(|i| format!("arg{i:03},")).collect();
        measure(
            Goal::Script,
            &format!(
                "function f(x,{names}x) {{ return [arguments, () => ++x]; }}
                 const pairs = Array.from({{length: 4}}, () => f(0,{}7));",
                "1,".repeat(n)
            ),
            &format!(
                "pairs.every(([a, next]) => {{
                a[0] = 3; a[{0}] = 4; return next() === 5 && a[{0}] === 5 && a[0] === 3;
            }})",
                n + 1
            ),
        )
    });
}

/// Several saved calls can share one long prologue with many duplicates
/// but retain just one mapped index per invocation.
#[test]
fn shared_mapped_arguments() {
    growth(64, |n| {
        measure(
            Goal::Script,
            &format!(
                "function f(y,{}x) {{ return [arguments, () => y]; }}
                 const pairs = Array.from({{length: {n}}}, () => f(42));",
                "x,".repeat(n * 4)
            ),
            "pairs.every(([a, read]) => { a[0] = 7; return read() === 7; })",
        )
    });
}

/// Vary both endpoints of views over one immutable UTF-16 store. Discount
/// the cost of reading the same backing text without any views.
#[test]
fn overlapping_string_views() {
    let extra = |n: usize| {
        let run = |count| {
            measure(
                Goal::Script,
                &format!(
                    "const text = 'abc💡'.repeat({}); let last = text;
                     for (let i = 1; i <= {count}; ++i) last = text.slice(i, -i);",
                    32 * n
                ),
                &format!("last === text.slice({count}, text.length - {count})"),
            )
            .checks
        };
        run(n) - run(0)
    };
    let [small, large] = [256, 512].map(extra);
    assert!(2 * large <= 5 * small, "small: {small}, large: {large}");
}

/// Every window places B at a different position among A pairs. The two
/// pairs have the same digest even after a shared prefix, so hash equality
/// alone can neither prove duplicates nor justify all-pairs comparisons.
#[test]
fn colliding_string_views() {
    let extra = |n: usize, padding: usize| {
        let run = |count| {
            measure(
                Goal::Script,
                &format!(
                    r#"const unrelated = "z".repeat({padding});
                    const a = "\ua2ff\u4093".repeat({}), text = a + "\0\ud800" + a;
                    let last = text;
                    for (let i = 0; i < {count}; ++i) last = text.slice(2*i, 2*(i+{n}));"#,
                    n - 1
                ),
                &format!(
                    "last === ({count} ? text.slice({}, {}) : text)",
                    2 * n - 2,
                    4 * n - 2
                ),
            )
            .checks
        };
        run(n) - run(0)
    };
    let [small, large] = [256, 512].map(|n| extra(n, 0));
    // Unrelated text must not enter the rank calculation on a collision.
    let padded = extra(256, 8192);
    assert!(padded < 2 * small, "small: {small}, padded: {padded}");
    assert!(4 * large <= 11 * small, "small: {small}, large: {large}");
}
