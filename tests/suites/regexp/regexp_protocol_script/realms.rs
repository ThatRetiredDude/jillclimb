//! Borrowed `RegExp` methods in explicitly granted secondary realms.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExtensionHost, ExtensionId, Host, HostBinding, HostCall, HostResult, Policy,
    Realm, RealmSetup, Value, compile,
};

const EMPTY: RealmSetup = RealmSetup::new(None, &[]);
const OTHER: ExtensionId = ExtensionId::new(0);

struct Services;

impl jillclimb_interpreter::SecondaryRealmHost for Services {
    type Realms = jillclimb_host::ChildGrant;

    fn secondary_realms(&self) -> &Self::Realms {
        Self::Realms::select(true)
    }
}

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

jillclimb_host::implement_storage!(Services; realms);

impl ExtensionHost for Services {
    async fn extension(
        &self,
        service: ExtensionId,
        _: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        Ok((service == OTHER).then_some(HostResult::CreateRealm(&EMPTY)))
    }
}

fn check(source: &str) {
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Services, &policy);
        let create = HostBinding::Function {
            arity: 0,
            service: OTHER,
        };
        run(realm.install(None, "create", create)).unwrap();
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// A foreign exec returns its own arrays when selected by another realm's
/// matcher. A non-callable override falls back to the matcher's realm.
#[test]
fn exec_result_realm() {
    check(
        r#"
        const F = create(), rx = new F.RegExp("(a)", "d");
        const match = RegExp.prototype[Symbol.match];
        const direct = rx.exec("ab");
        const dynamic = match.call(rx, "ab");
        rx.exec = null;
        const fallback = match.call(rx, "ab");
        direct instanceof F.Array && direct[1] === "a" &&
            dynamic instanceof F.Array && dynamic[1] === "a" &&
            dynamic.indices[1] instanceof F.Array && dynamic.indices[1][1] === 1 &&
            fallback instanceof Array && fallback[1] === "a" &&
            fallback.indices[1] instanceof Array && fallback.indices[1][0] === 0
    "#,
    );
}

/// A guest getter may select a foreign exec on a local matcher. The
/// borrowed call creates its result and any errors in the foreign realm.
#[test]
fn method_getter_returns_foreign_exec() {
    check(
        r#"
        const F = create(), exec = F.RegExp.prototype.exec;
        const rx = /x/;
        let reads = 0;
        Object.defineProperty(rx, "exec", {get() { ++reads; return exec; }});
        const match = rx[Symbol.match]("yx");
        let caught = false;
        try { RegExp.prototype.test.call({ exec }, "x"); }
        catch(e) { caught = e instanceof F.TypeError && !(e instanceof TypeError); }
        match[0] === "x" && match.index === 1 && match instanceof F.Array &&
            reads === 1 && caught
    "#,
    );
}

/// A borrowed symbol method rejects primitive receivers before reading its
/// subject. Escape rejects objects without unboxing. Each error uses the
/// executing intrinsic even when both globals hide their constructors.
#[test]
fn early_argument_errors() {
    check(
        r#"
        const F = create(), local = TypeError.prototype, foreign = F.TypeError.prototype;
        const sentinel = {};
        let reads = 0;
        function poison() { ++reads; throw sentinel; }
        Object.defineProperty(globalThis, 'TypeError', {get: poison});
        Object.defineProperty(F, 'TypeError', {get: poison});
        const subject = new Proxy(new String('private'), {get: poison});
        function rejects(action, proto, message) {
            try { action(); }
            catch(e) {
                const own = Object.getOwnPropertyDescriptor(e, 'message');
                if (Object.getPrototypeOf(e) !== proto || !own || own.enumerable ||
                    !own.writable || !own.configurable || own.value !== message) throw 1;
                return;
            }
            throw 2;
        }
        for (const C of [RegExp, F.RegExp]) {
            const proto = C === RegExp ? local : foreign;
            const search = C.prototype[Symbol.search], all = C.prototype[Symbol.matchAll];
            rejects(() => C.escape(subject), proto, 'RegExp.escape requires a string argument');
            if (C.escape.call(subject, 'a') !== '\\x61') throw 3;
            for (const receiver of [null, undefined, false, 0, '', 1n, Symbol()]) {
                rejects(() => search.call(receiver, subject), proto,
                        'RegExp.prototype[Symbol.search] method called on incompatible value');
                rejects(() => all.call(receiver, subject), proto,
                        'RegExp.prototype[Symbol.matchAll] method called on incompatible value');
            }
        }
        if (reads !== 0) throw 4;
        const generic = {lastIndex: -0, exec() { return {index: 17} }};
        const search = F.RegExp.prototype[Symbol.search];
        try { search.call(generic, subject); throw 5; } catch(e) { if (e !== sentinel) throw 6; }
        reads === 1 && search.call(generic, 'x') === 17 && Object.is(generic.lastIndex, -0)
    "#,
    );
}

/// Flags and source accessors recognize their own prototype even when
/// read during a foreign `toString` or flags operation.
#[test]
fn borrowed_display_getters() {
    check(
        r#"
        const F = create(), other = F.RegExp.prototype;
        const local = RegExp.prototype;
        const flags = Object.getOwnPropertyDescriptor(local, "flags").get;
        const both = other.flags === "" && local.source === "(?:)";
        both && flags.call(other) === "" &&
            local.toString.call(other) === "/(?:)/" &&
            other.toString.call(local) === "/(?:)/"
    "#,
    );
}

/// Interleaved local and foreign accessors preserve lookup order and
/// construct a brand error in the getter's realm.
#[test]
fn borrowed_flag_error() {
    check(
        r#"
        const F = create(), proto = F.RegExp.prototype;
        const flags = Object.getOwnPropertyDescriptor(RegExp.prototype, "flags").get;
        const dot = Object.getOwnPropertyDescriptor(proto, "dotAll").get;
        if (dot.call(/a/s) !== true) throw 1;
        let log = "";
        const object = {
            get global() { log += "g"; return true; },
            get unicode() { log += "u"; return true; }
        };
        Object.defineProperty(object, "dotAll", {get:dot});
        try { flags.call(object); }
        catch(e) { if (e instanceof F.TypeError && !(e instanceof TypeError)) log += "F"; }
        log === "gF"
    "#,
    );
}

/// Annex B.2.4.1 permits recompilation of any branded receiver, even
/// from another realm. Both prototype and instance identity survive.
#[test]
fn annex_b_compile_across_realms() {
    check(
        r#"
        const F = create(), local = /(a)/y, foreign = new F.RegExp("(b)", "i");
        const lc = RegExp.prototype.compile, fc = F.RegExp.prototype.compile;
        local.lastIndex = 23;
        foreign.lastIndex = 9;
        const right = lc.call(foreign, "z", "gy");
        const left = fc.call(local, "q", "iu");
        let caught = false;
        try { fc.call(new Proxy(local, {}), "x"); }
        catch(e) { caught = e instanceof F.TypeError && !(e instanceof TypeError); }
        caught && left === local && right === foreign &&
            Object.getPrototypeOf(local) === RegExp.prototype &&
            Object.getPrototypeOf(foreign) === F.RegExp.prototype &&
            local.lastIndex === 0 && foreign.lastIndex === 0 &&
            local.flags === "iu" && foreign.flags === "gy" &&
            local.test("Q") && foreign.test("z") && foreign.lastIndex === 1
    "#,
    );
}

/// The creation realm owns the iterator and its result wrappers. A
/// foreign species owns the matching arrays and their nested indices.
#[test]
fn species_matcher_in_foreign_realm() {
    check(
        r#"
        const F = create(), rx = /(a)/gd;
        rx.constructor = { [Symbol.species]: F.RegExp };
        const iter = rx[Symbol.matchAll]("aba");
        const first = iter.next(), second = iter.next(), end = iter.next();
        iter instanceof Object && first instanceof Object && !first.done && !second.done &&
            first.value instanceof F.Array && first.value[1] === "a" &&
            second.value.indices instanceof F.Array && second.value.indices[1][0] === 2 &&
            end.done && rx.lastIndex === 0
    "#,
    );
}

/// A detached secondary setter can invoke primary guest code. Its
/// continuation still writes the secondary input. Wrong receivers fail
/// before conversion and produce errors in the accessor's realm.
#[test]
fn legacy_input_reentry() {
    check(
        r#"
        const F = create(), ctor = F.RegExp, local = RegExp;
        const desc = Object.getOwnPropertyDescriptor(ctor, "input");
        local.input = "initial"; ctor.$_ = "other";
        let trace = "";
        const value = { [Symbol.toPrimitive](hint) {
            trace += hint;
            local.input = "local";
            ctor.$_ = "nested";
            return 23n;
        }};
        try { desc.get.call(local); }
        catch(e) { if (e instanceof F.TypeError && !(e instanceof TypeError)) trace += "G"; }
        try { desc.set.call(local, value); }
        catch(e) { if (e instanceof F.TypeError && !(e instanceof TypeError)) trace += "S"; }
        const saved = desc.get.call(ctor);
        F.RegExp = null;
        const done = desc.set.call(ctor, value);
        saved === "other" && trace === "GSstring" && done === undefined &&
            desc.get.call(ctor) === "23" && ctor.$_ === "23" &&
            local.input === "local" && local.$_ === "local"
    "#,
    );
}

/// The owner of an exec function and the matcher must agree before
/// changing either realm's private slots.
#[test]
fn exec_tracks_only_the_current_owner() {
    check(
        r#"
        const F = create(), far = new F.RegExp("(.)"), near = /(.)/;
        if (!near.test("P") || !far.test("F") || RegExp.$1 !== "P" || F.RegExp.$1 !== "F") throw 1;
        const borrowed = near.exec.call(far, "A");
        const remote = far.exec.call(near, "B");
        if (!(borrowed instanceof Array) || borrowed[1] !== "A" ||
            !(remote instanceof F.Array) || remote[1] !== "B" ||
            RegExp.$1 !== "P" || F.RegExp.$1 !== "F") throw 2;
        const test = RegExp.prototype.test;
        if (!test.call(far,"C") || F.RegExp.$1 !== "C") throw 3;
        far.exec = null;
        test.call(far, "D") && RegExp.$1 === "P" && F.RegExp.$1 === "C"
    "#,
    );
}

/// A foreign new target supplies the prototype. The instance still
/// belongs to the allocating realm and cannot update its captures.
#[test]
fn constructor_realm_and_instance_prototype() {
    check(
        r#"
        const F = create(), local = RegExp, other = F.RegExp;
        const mixed = Reflect.construct(local, ["(x)"], other);
        if (Object.getPrototypeOf(mixed) !== other.prototype) throw 1;
        if (!/(P)/.test("P") || !new other("(F)").test("F")) throw 2;
        if (mixed.exec("x")[1] !== "x" || local.$1 !== "P" || other.$1 !== "F") throw 3;
        const m = local.prototype.exec.call(mixed, "x");
        let invalid = false;
        try { local.$1; } catch (e) { invalid = e instanceof TypeError; }
        m instanceof Array && m[1] === "x" && invalid && other.$1 === "F" &&
            /(r)/.test("r") && local.$1 === "r" && other.$1 === "F"
    "#,
    );
}

/// Foreign split and iterator species own their captures. Replacement
/// callbacks can match in either realm without losing those effects.
#[test]
fn foreign_species_and_nested_callbacks() {
    check(
        r#"
        const F = create(), rx = /(,)/g;
        if (!/(P)/.test("P")) throw 1;
        rx.constructor = { [Symbol.species]: F.RegExp };
        const parts = "a,b".split(rx);
        if (!(parts instanceof Array) || parts.length !== 3 || parts[1] !== "," ||
            RegExp.$1 !== "P" || F.RegExp.input !== "a,b") throw 2;
        const i = rx[Symbol.matchAll](",x,");
        if (i.next().value.index !== 0 || F.RegExp.rightContext !== "x,") throw 3;
        const far = new F.RegExp("([0-9])","g");
        let log = "";
        const text = RegExp.prototype[Symbol.replace].call(far, "a1b2", function (m, group) {
            log += F.RegExp.$1 + RegExp.$1;
            /(L)/.test("L");
            new F.RegExp("(M)").test("M");
            return group + m;
        });
        text === "a11b22" && log === "2PML" &&
            RegExp.$1 === "L" && F.RegExp.$1 === "M" &&
            i.next().value.index === 2 && F.RegExp.leftContext === ",x" &&
            F.RegExp.$1 === "," && RegExp.$1 === "L" && i.next().done
    "#,
    );
}
