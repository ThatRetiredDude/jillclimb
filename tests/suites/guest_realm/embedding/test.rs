//! Interactions between distinct ECMAScript globals within one running instance.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::poll_fn;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb::{
    Capability, CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault, Host,
    HostBinding, HostCall, HostResult, Limit, Policy, Program, Realm, RealmSetup, Resource,
    Timeout, Value, compile,
};
use jillclimb_host::{Local, run};

macro_rules! storage {
    (HeapSlots, heap_slots, $element:ty) => {
        type HeapSlots = Vec<$element>;

        async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
            poll_fn(|_| {
                if self.pause.load(Relaxed) {
                    Poll::Pending
                } else {
                    Poll::Ready(jillclimb_host::storage(count))
                }
            })
            .await
        }
    };
    ($buffer:ident, $request:ident, $element:ty) => {
        jillclimb_host::implement_storage!($buffer, $request, $element);
    };
}

const CREATE: ExtensionId = ExtensionId::new(1);
static SETUP: RealmSetup = RealmSetup::new(None, &[]);

#[derive(Default)]
struct Services {
    pause: AtomicBool,
    cancelled: AtomicBool,
    revoked: AtomicBool,
    call_limit: Option<usize>,
    clock: jillclimb_host::ManualClock,
}

impl Services {
    fn start(&self, policy: &Policy) -> Realm<'_, Self> {
        let realm = Realm::new(self, policy);
        let binding = HostBinding::Function {
            arity: 0,
            service: CREATE,
        };
        run(realm.install(None, "create", binding)).unwrap();
        realm
    }
}

impl jillclimb::SecondaryRealmHost for Services {
    type Realms = jillclimb_host::ChildGrant;

    fn secondary_realms(&self) -> &Self::Realms {
        Self::Realms::select(!self.revoked.load(Relaxed))
    }
}

impl jillclimb::StringCompilationHost for Services {
    type Compilation = jillclimb_host::ScriptGrant;

    fn string_compilation(&self) -> &Self::Compilation {
        Self::Compilation::select(true)
    }
}

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl ExtensionHost for Services {
    async fn extension(
        &self,
        service: ExtensionId,
        call: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        assert_eq!(service, CREATE);
        self.pause
            .store(call.arguments() == [Value::Boolean(true)], Relaxed);
        Ok(Some(HostResult::CreateRealm(&SETUP)))
    }
}

impl jillclimb::ClockHost<TryReserveError> for Services {
    type Clock = jillclimb_host::ManualClock;

    fn clock(&self) -> &Self::Clock {
        &self.clock
    }
}

impl<C: Copy + Send> jillclimb::StackHost<C> for Services {
    type Callers = Self;

    fn frame_provider(&self) -> &Self::Callers {
        self
    }

    fn call_limit(&self) -> Option<usize> {
        self.call_limit
    }
}

jillclimb_host::implement_storage!(Services => storage; clock, realms, scripts, callers);

fn program(source: &str) -> Program<Vec<u8>> {
    run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap_or_else(|e| panic!("{source}: {e}"))
}

fn check(realm: &Realm<'_, Services>, source: &str) {
    let value = run(realm.execute(&program(source))).unwrap_or_else(|e| panic!("{source}: {e}"));
    assert_eq!(value, Value::Boolean(true), "{source}");
}

/// Argument forwarding must preserve objects by identity. Sloppy receiver
/// boxing, arguments objects and array literals belong to the function's realm.
#[test]
fn forwarded_arguments_and_receivers() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(
        &realm,
        r"
        let other = create();
        let f = other.Function('a', 'return [this, arguments, a, globalThis]');
        let marker = {};
        let bound = Function.prototype.bind.call(f, 5, marker);
        let values = {get length(){ return 1 }, get 0(){ return marker }};
        let result = Reflect.apply(bound, null, values);
        Object.getPrototypeOf(result) === other.Array.prototype &&
        Object.getPrototypeOf(result[0]) === other.Number.prototype &&
        Object.getPrototypeOf(result[1]) === other.Object.prototype &&
        result[1].length === 2 && result[1][1] === marker &&
        result[2] === marker && result[3] === other &&
        f.call(null)[0] === other && typeof other.create === 'undefined'
    ",
    );
}

/// A boxed integer keeps its prototype across globals. For a primitive,
/// JSON looks up `toJSON` in the serializing function's realm.
#[test]
fn crossed_integer_serialization() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(
        &realm,
        r#"
        'use strict';
        const g = create(), n = 9007199254740993n;
        const local = Object(n), foreign = g.Object(n);
        let threw = false;
        try { g.JSON.stringify(local) }
        catch (e) { threw = e instanceof g.TypeError && !(e instanceof TypeError) }
        BigInt.prototype.toJSON = function() { return 'local-' + typeof this };
        g.BigInt.prototype.toJSON = function() { return 'foreign-' + typeof this };
        threw && BigInt.prototype.valueOf.call(foreign) === n &&
        g.BigInt.prototype.valueOf.call(local) === n &&
        g.JSON.stringify([local, n]) === '["local-object","foreign-bigint"]' &&
        JSON.stringify([foreign, n]) === '["foreign-object","local-bigint"]'
    "#,
    );
}

/// Construction falls back to the new target's realm. The first compare
/// getter owns the cached callable and its errors across all three globals.
#[test]
fn crossed_collator() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = host.start(&policy);
        check(
            &realm,
            r"
            const g = create(), h = create(), proto = Object.getPrototypeOf;
            const target = h.Function('').bind(null);
            let trace = '';
            Object.defineProperty(target, 'prototype', {get(){ trace += 'p'; return 0; }});
            const options = {get numeric(){ trace += 'n'; return true; }};
            const c = Reflect.construct(g.Intl.Collator, ['en', options], target);
            const get = Object.getOwnPropertyDescriptor(Intl.Collator.prototype, 'compare').get;
            const cmp = get.call(c);
            const y = {toString(){ trace += 'y'; return '10'; }};
            const result = cmp('2', y);
            let correctError = false;
            try { cmp(Symbol(), y) }
            catch (e) { correctError = e instanceof TypeError }
            const record = g.Intl.Collator.prototype.resolvedOptions.call(c);
            trace === 'pny' && result < 0 && correctError &&
                proto(c) === h.Intl.Collator.prototype &&
                cmp === c.compare && proto(cmp) === Function.prototype &&
                proto(record) === g.Object.prototype && proto(c.resolvedOptions()) === h.Object.prototype
            ",
        );
    }
}

/// A borrowed formatter and nested JSON calls resume in their own realms
/// after invoking callbacks whose globals belong to a third realm.
#[test]
fn nested_json_and_date_formatting() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(
        &realm,
        r"
        const reader = create(), writer = create(), proto = Object.getPrototypeOf;
        const format = writer.Intl.DateTimeFormat.prototype.formatRangeToParts;
        const dt = new Intl.DateTimeFormat('en', {hour:'numeric',timeZone:'UTC'});
        let trace = '';
        const start = {valueOf(){
            const data = reader.JSON.parse('[1.00]', function(k,v,c) {
                if (proto(c) !== reader.Object.prototype) throw 1;
                if (proto(this) !== (k ? reader.Array : reader.Object).prototype) throw 2;
                trace += k || 'root';
                return k ? JSON.rawJSON(c.source) : v;
            });
            trace += writer.JSON.stringify(data, function(k,v) {
                if (!k && proto(this) !== writer.Object.prototype) throw 3;
                return v;
            });
            return 0;
        }};
        const end = {valueOf(){ trace += 'end'; return 3600000; }};
        const parts = format.call(dt, start, end);
        trace === '0root[1.00]end' && proto(parts) === writer.Array.prototype &&
            parts.some(p => p.source === 'startRange') &&
            parts.some(p => p.source === 'endRange') &&
            parts.every(p => proto(p) === writer.Object.prototype)
        ",
    );
}

/// A primitive prototype selects the ultimate new target's realm through a
/// bound function. A foreign intrinsic Array is ignored only as the constructor.
#[test]
fn constructor_and_species_fallback() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(
        &realm,
        r"
        let other = create();
        let target = Function.prototype.bind.call(other.Function(''), null);
        let calls = 0;
        Object.defineProperty(target, 'prototype', { get() {
            if (this !== target) throw 1;
            calls++;
            return false;
        } });
        function Base() { this.target = new.target }
        let obj = Reflect.construct(Base, [], target);
        calls === 1 && obj.target === target &&
        Object.getPrototypeOf(obj) === other.Object.prototype
    ",
    );
    check(
        &realm,
        r"
        let a = other.Array(1,2);
        let local = Array.prototype.map.call(a, x=>x);
        a.constructor = { [Symbol.species]: other.Array };
        let foreign = Array.prototype.map.call(a, x=>x);
        Object.getPrototypeOf(local) === Array.prototype &&
        Object.getPrototypeOf(foreign) === other.Array.prototype &&
        foreign[1] === local[1] && foreign[1] === 2
    ",
    );
}

/// A primitive prototype uses the new target's realm. Only that path
/// visits bound and proxy targets after the getter may have revoked one.
#[test]
fn disposable_prototypes() {
    let host = Services::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = host.start(&policy);
        check(
            &realm,
            r"
            const other = create(), marker = {}, proto = {};
            for (const name of ['DisposableStack', 'AsyncDisposableStack']) {
                const C = globalThis[name], foreign = other[name].prototype;
                const bound = other.Object.bind(null);
                const plain = Reflect.construct(C, [], bound);
                if (Object.getPrototypeOf(plain) !== foreign) throw 1;
                for (const result of [null, proto, marker, false]) {
                    const p = Proxy.revocable(bound, {});
                    const target = Function.prototype.bind.call(p.proxy, null);
                    let calls = 0, thrown, stack;
                    Object.defineProperty(target, 'prototype', {get() {
                        if (this !== target) throw 2;
                        ++calls;
                        if (result !== false) p.revoke();
                        if (result === marker) throw marker;
                        return result;
                    }});
                    try { stack = Reflect.construct(C, [], target); }
                    catch (e) { thrown = e; }
                    if (calls !== 1) throw 3;
                    if (result === marker && thrown !== marker) throw 4;
                    if (result === null && !(thrown instanceof TypeError)) throw 5;
                    if (result === proto && Object.getPrototypeOf(stack) !== proto) throw 6;
                    if (result === false) {
                        if (Object.getPrototypeOf(stack) !== foreign) throw 7;
                        const moved = C.prototype.move.call(stack);
                        if (!stack.disposed || moved.disposed ||
                            Object.getPrototypeOf(moved) !== C.prototype) throw 8;
                    }
                }
            }
            true
        ",
        );
    }
}

/// A prototype trap revokes its own proxy before suspending. After a thread
/// switch only a primitive result requires walking the revoked new target.
#[test]
fn suspended_disposable_prototype() {
    let source = r"
        function construct(name, primitive) {
            let other, calls = 0, stack, thrown;
            const pair = Proxy.revocable(function() {}, {
                get(target, key, receiver) {
                    if (key !== 'prototype' || receiver !== pair.proxy) throw 1;
                    calls++;
                    pair.revoke();
                    other = create(true);
                    return primitive ? null : other[name].prototype;
                }
            });
            try { stack = Reflect.construct(globalThis[name], [], pair.proxy); }
            catch (e) { thrown = e; }
            if (calls !== 1 || !other) return false;
            if (primitive) return thrown instanceof TypeError && stack === undefined;
            return Object.getPrototypeOf(stack) === other[name].prototype && stack.disposed === false;
        }
    ";
    for name in ["DisposableStack", "AsyncDisposableStack"] {
        for primitive in [false, true] {
            let code = program(&format!("{source} construct('{name}', {primitive})"));
            for policy in [Policy::default(), Policy::permissive()] {
                let host = Services::default();
                let realm = host.start(&policy);
                let mut pending = pin!(realm.execute(&code));
                let mut cx = Context::from_waker(Waker::noop());
                assert!(pending.as_mut().poll(&mut cx).is_pending());
                assert!(matches!(realm.has_ready_job(), Err(ExecutionError::Busy)));
                host.pause.store(false, Relaxed);
                let result =
                    std::thread::scope(|scope| scope.spawn(move || run(pending)).join().unwrap());
                assert_eq!(result.unwrap(), Value::Boolean(true), "{name} {primitive}");
            }
        }
    }
}

/// Species construction allocates both the view and its buffer in the
/// selected constructor's realm, not necessarily the borrowed method's.
#[test]
fn typed_species_buffer_realm() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(
        &realm,
        r"
        const other = create(), source = new Uint8Array([11]);
        const proto = Object.getPrototypeOf, methods = other.Uint8Array.prototype;
        const slice = methods.slice.call(source);
        const mapped = methods.map.call(source, x => x + 1);
        source.constructor = undefined;
        const fallback = methods.slice.call(source);
        proto(slice) === Uint8Array.prototype && slice[0] === 11 &&
        proto(slice.buffer) === ArrayBuffer.prototype &&
        proto(mapped.buffer) === ArrayBuffer.prototype && mapped[0] === 12 &&
        proto(fallback) === other.Uint8Array.prototype &&
        proto(fallback.buffer) === other.ArrayBuffer.prototype
        ",
    );
}

/// A constructor error after species selection belongs to the constructor's
/// realm, even when the borrowed method resumes after a guest getter.
#[test]
fn typed_species_error_realm() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(
        &realm,
        r"
        const other = create(), source = new other.Uint8Array(2);
        let error;
        source.constructor = {
            get [Symbol.species]() {
                source.buffer.transfer();
                return other.Uint8Array;
            }
        };
        try { Uint8Array.prototype.subarray.call(source, 1) }
        catch (e) { error = e }
        Object.getPrototypeOf(error) === other.TypeError.prototype
        ",
    );
}

/// A borrowed copying method chooses its own realm and the receiver's
/// element type, even after a comparator calls back into a different realm.
#[test]
fn borrowed_typed_array_copies() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = host.start(&policy);
        check(
            &realm,
            r"
            const other = create(), source = new BigInt64Array([9n, 4n]);
            const proto = Object.getPrototypeOf;
            Object.defineProperty(source, 'constructor', { get() { throw 1 } });
            let compared = false;
            const sorted = other.Uint8Array.prototype.toSorted.call(source, (a, b) => {
                const reversed = source.toReversed();
                if (proto(reversed) !== BigInt64Array.prototype || reversed[0] !== 4n)
                    throw 2;
                compared = true;
                return a < b ? -1 : a > b ? 1 : 0;
            });
            let trace = '';
            const changed = Uint8Array.prototype.with.call(sorted,
                { valueOf() { trace += 'i'; return -1 } },
                { valueOf() { trace += 'v'; return 7n } });
            compared && trace === 'iv' && source[0] === 9n &&
                proto(sorted) === other.BigInt64Array.prototype &&
                proto(sorted.buffer) === other.ArrayBuffer.prototype &&
                proto(changed) === BigInt64Array.prototype &&
                proto(changed.buffer) === ArrayBuffer.prototype &&
                sorted[0] === 4n && sorted[1] === 9n &&
                changed[0] === 4n && changed[1] === 7n
            ",
        );
    }
}

/// Borrowed sort methods create their result or error in the method's realm
/// after returning from proxy traps and a comparison in the caller's realm.
#[test]
fn borrowed_sort_resumptions() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = host.start(&policy);
        check(
            &realm,
            r"
            const other = create(), methods = other.Array.prototype;
            const target = [12, , 3];
            let rejected;
            const proxy = new Proxy(target, {
                get(t, k, r) { if (r !== proxy) throw 1; return t[k] },
                set(t, k, v, r) {
                    if (r !== proxy) throw 2;
                    if (k === '1') { rejected = v; return false }
                    t[k] = v;
                    return true;
                }
            });
            const compare = (a, b) => ({ valueOf() { return a - b } });
            const copy = methods.toSorted.call(proxy, compare);
            if (target[0] !== 12 || 1 in target) throw 3;
            let refused = false;
            try { methods.sort.call(proxy, compare) }
            catch (e) { refused = Object.getPrototypeOf(e) === other.TypeError.prototype }
            refused && rejected === 12 && methods !== Array.prototype &&
                Object.getPrototypeOf(copy) === methods &&
                copy[0] === 3 && copy[1] === 12 && Object.hasOwn(copy, 2) &&
                copy[2] === undefined && target[0] === 3 && !(1 in target) && target[2] === 3
            ",
        );
    }
}

/// A derived constructor's return is checked in its caller's realm.
/// Errors thrown while evaluating its body keep their original identity.
#[test]
fn derived_return_errors_follow_the_caller() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = host.start(&policy);
        check(
            &realm,
            r"
            let a = create(), b = create();
            let C = a.eval('(class extends null { constructor(x) { if (x === -1) return this; return x } })');
            let wrapped = new Proxy(C.bind(null), {});
            b.Parent = C;
            let D = b.eval('(class extends Parent { constructor(x) { super(x) } })');
            function raises(f, kind) {
                try { f() }
                catch (e) { return Object.getPrototypeOf(e) === kind.prototype }
                return false
            }
            let marker = {};
            new C(marker) === marker && new D(marker) === marker
        ",
        );
        for probe in [
            "raises(() => new C(1), TypeError)",
            "raises(() => new C(), ReferenceError)",
            "raises(() => new wrapped(1), TypeError)",
            "raises(() => b.Reflect.construct(wrapped, []), b.ReferenceError)",
            "raises(() => new D(1), b.TypeError)",
            "raises(() => new D(), b.ReferenceError)",
            "raises(() => new D(-1), a.ReferenceError)",
            "raises(() => wrapped(1), a.TypeError)",
        ] {
            check(&realm, probe);
        }
    }
}

/// A borrowed @@hasInstance runs in its own realm, even through a bound
/// target. An absent handler uses the caller's. Guest throws keep their identity.
#[test]
fn instance_error_realm() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = host.start(&policy);
        check(
            &realm,
            r"
            const other = create();
            const key = Symbol.hasInstance;
            const target = () => 0;
            let handler = other.Function.prototype[key];
            Object.defineProperty(target, key, {get() { return handler }});
            const bound = target.bind(null);
            function failsIn(ctor, expected) {
                try { ({}) instanceof ctor }
                catch (e) { return Object.getPrototypeOf(e) === expected.prototype }
                return false;
            }
            const crossed = failsIn(target, other.TypeError) &&
                failsIn(bound, other.TypeError) && failsIn(other.parseInt, other.TypeError);
            handler = null;
            const fallback = failsIn(bound, TypeError) && !(0 instanceof other.parseInt);
            handler = other.Function.prototype[key];
            const reason = {};
            Object.defineProperty(target, 'prototype', {get() { throw reason }});
            try { ({}) instanceof bound; false }
            catch (e) { e === reason && crossed && fallback }
        ",
        );
    }
}

/// Collection diagnostics use the borrowed method's realm independently
/// of the receiver's realm and either global `TypeError` binding.
#[test]
fn borrowed_collection_errors() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = host.start(&policy);
        check(
            &realm,
            r"
            const other = create();
            const local = TypeError.prototype, foreign = other.TypeError.prototype;
            TypeError = other.TypeError = null;
            const a = new Map(), b = new other.Map();
            function fails(action, proto) {
                try { action() } catch (e) {
                    return Object.getPrototypeOf(e) === proto &&
                           Object.hasOwn(e, 'message') && e.message.length > 0;
                }
                return false;
            }
            const size = Object.getOwnPropertyDescriptor(other.Set.prototype, 'size').get;
            local !== foreign && fails(() => other.Map(), foreign) &&
                fails(() => size.call(a), foreign) &&
                fails(() => other.Map.prototype.getOrInsertComputed.call(a, 1, 0), foreign) &&
                fails(() => Map.prototype.forEach.call(b, null), local) &&
                b.size === 0 && a.size === 0
        ",
        );
    }
}

/// Promise scheduling stays FIFO across globals. Result promises use the
/// constructor's realm, while handler results and errors use each handler's.
#[test]
fn reaction_realms() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(
        &realm,
        r"
        let other = create();
        let p = other.Promise.resolve(3);
        let log = 0;
        let q = p.then(x => { log = x; return [x] });
        let result = q.then(other.Function('arg',
            'globalThis.saved = arg; throw new RangeError()'));
        result.catch(e => {
            if (e instanceof other.RangeError && !(e instanceof RangeError)) log *= 10;
        });
        log === 0 && Object.getPrototypeOf(q) === other.Promise.prototype &&
        Object.getPrototypeOf(result) === other.Promise.prototype
    ",
    );
    for observation in [
        "log === 3 && !('saved' in other)",
        "log === 3 && other.saved[0] === 3 && Object.getPrototypeOf(other.saved) === Array.prototype",
        "log === 30 && !('saved' in globalThis)",
    ] {
        assert!(run(realm.run_next_job()).unwrap());
        check(&realm, observation);
    }
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Alternating calls share one guest frame limit. A quota failure passes
/// through a pending catch in the original global.
#[test]
fn frame_boundary() {
    let host = Services::default();
    let mut policy = Policy::permissive();
    policy.set(Resource::Frames, Limit::Finite(8));
    let realm = host.start(&policy);
    check(
        &realm,
        r"
        let other = create();
        function local(n) { return n === 0 || foreign(n-1) }
        other.local = local;
        let foreign = other.Function('n', 'return n === 0 || local(n-1)');
        local(6)
    ",
    );
    assert!(matches!(
        run(realm.execute(&program("try {local(7)} catch(e) {false}"))),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
    ));
}

/// The two globals share one allowance for compilation from guest strings,
/// even when the calls are made from separate top-level evaluations.
#[test]
fn parse_work_boundary() {
    let host = Services::default();
    let mut policy = Policy::permissive();
    let first = "let other = create(); let s = '1;'.repeat(64); eval(s) === 1";
    let second = "other.eval(s) === 1";
    let baseline = host.start(&policy);
    check(&baseline, first);
    check(&baseline, second);
    policy.set(
        Resource::ParseWork,
        Limit::Finite(baseline.used(Resource::ParseWork).unwrap()),
    );
    let realm = host.start(&policy);
    check(&realm, first);
    check(&realm, second);
    assert!(matches!(
        run(realm.execute(&program("try {other.eval('2')} catch(e) {false}"))),
        Err(ExecutionError::Fault(Fault::Exhausted(Resource::ParseWork)))
    ));
}

/// An in-flight realm cannot be entered again. Revocation and cancellation
/// during provisional storage must prevent publication in either preset.
#[test]
fn interrupted_creation() {
    use jillclimb::{SecondaryRealmHost, SecondaryRealmPermission};

    let program = program("try { create(true) } catch(e) { 1 }");
    for policy in [Policy::default(), Policy::permissive()] {
        for cancel in [true, false] {
            let host = Services::default();
            let realm = host.start(&policy);
            let mut pending = pin!(realm.execute(&program));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(matches!(pending.as_mut().poll(&mut cx), Poll::Pending));
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Busy)
            ));
            let prior = host.secondary_realms();
            host.cancelled.store(cancel, Relaxed);
            host.revoked.store(!cancel, Relaxed);
            assert!(prior.granted());
            assert_eq!(host.secondary_realms().granted(), cancel);
            host.pause.store(false, Relaxed);
            let result = pending.poll(&mut cx);
            assert!(
                matches!(
                    (cancel, &result),
                    (
                        true,
                        Poll::Ready(Err(ExecutionError::Fault(Fault::Cancelled)))
                    ) | (
                        false,
                        Poll::Ready(Err(ExecutionError::Fault(Fault::MissingCapability(
                            Capability::SecondaryRealms
                        ))))
                    )
                ),
                "{result:?}"
            );
            host.cancelled.store(false, Relaxed);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(Fault::InvalidState))
            ));
        }
    }
}

/// A suspended creation can publish distinct globals on another thread.
/// Dropping it retires the instance and permits retry with a fresh one.
#[test]
fn resume_or_drop_child_creation() {
    let script = program("let child = create(true); child.Array !== Array");
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        for resume in [false, true] {
            let realm = host.start(&policy);
            {
                let mut pending = pin!(realm.execute(&script));
                let mut cx = Context::from_waker(Waker::noop());
                assert!(pending.as_mut().poll(&mut cx).is_pending());
                assert!(matches!(
                    run(realm.execute(&script)),
                    Err(ExecutionError::Busy)
                ));
                if resume {
                    host.pause.store(false, Relaxed);
                    let result = std::thread::scope(|scope| {
                        scope.spawn(move || run(pending)).join().unwrap()
                    });
                    assert_eq!(result.unwrap(), Value::Boolean(true));
                }
            }
            if resume {
                check(
                    &realm,
                    "Array.isArray(new child.Array()) && child.globalThis === child",
                );
            } else {
                host.pause.store(false, Relaxed);
                assert!(matches!(
                    run(realm.execute(&script)),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
            }
        }
    }
}

/// Deep mutual calls switch globals on the guest stack. Both globals
/// restore their lexical bindings when the calls unwind.
#[test]
fn crossed_stack_depth() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let host = Services::default();
            let realm = host.start(&Policy::default());
            check(
                &realm,
                r"
                let other = create();
                let step = 1;
                other.step = 2;
                function local(n) { return n === 0 ? 0 : foreign(n - 1) + step }
                other.local = local;
                let foreign = other.Function('n','return local(n - 1) + step');
                local(480) === 720
            ",
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// The queued function chooses the realm for allocations made before
/// calling it, including resolving functions and proxy argument arrays.
#[test]
fn deferred_callback_realms() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(
        &realm,
        r"
        let other = create();
        let then = other.Function('ok', 'bad',
            'globalThis.resolvers = ok instanceof Function && bad instanceof Function; ok(3)');
        let seen;
        let target = Function.prototype.bind.call(other.Function(''), null);
        let handler = new Proxy(target, {
            apply(t, r, args) { seen = args instanceof other.Array && args[0] === 3 }
        });
        Promise.resolve({then}).then(handler);
        seen === undefined && other.resolvers === undefined
    ",
    );
    assert!(run(realm.run_next_job()).unwrap());
    check(&realm, "other.resolvers && seen === undefined");
    assert!(run(realm.run_next_job()).unwrap());
    check(&realm, "seen");
    // Reverse the globals and use the rejection handler.
    check(
        &realm,
        r"
        let reverse;
        let cb = new other.Proxy(function(){}, {
            apply(t, r, args) { reverse = args instanceof Array && args[0] === 5 }
        });
        other.Promise.reject(5).catch(cb);
        reverse === undefined
    ",
    );
    assert!(run(realm.run_next_job()).unwrap());
    check(&realm, "reverse");
    assert!(!run(realm.run_next_job()).unwrap());
}

/// A callback revoked after scheduling still rejects in the unique
/// realm. The job must run the rejection handler on a separate turn.
#[test]
fn revoked_single_realm() {
    let host = Services::default();
    let realm = host.start(&Policy::permissive());
    check(
        &realm,
        r"
        let pair = Proxy.revocable(() => 1, {});
        let rejected = false;
        Promise.resolve(1).then(pair.proxy).catch(error => rejected = error instanceof TypeError);
        pair.revoke();
        !rejected
    ",
    );
    assert!(run(realm.run_next_job()).unwrap());
    check(&realm, "!rejected");
    assert!(run(realm.run_next_job()).unwrap());
    check(&realm, "rejected");
    assert!(!run(realm.run_next_job()).unwrap());
}

/// Parked Array factories and asynchronous generators retain their
/// defining intrinsics when the host delivers each job separately.
#[test]
fn suspended_native_and_generator() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(
        &realm,
        r"
        let other = create();
        let gen = other.eval('(async function* () { yield [3] })()');
        let pending = other.Array.fromAsync(gen);
        let seen = 0;
        pending.then(a => {
            if (a instanceof other.Array && a[0] instanceof other.Array) seen = a[0][0];
        });
        pending instanceof other.Promise && seen === 0
    ",
    );
    for _ in 0..16 {
        if !run(realm.run_next_job()).unwrap() {
            break;
        }
    }
    assert!(!run(realm.run_next_job()).unwrap());
    check(&realm, "seen === 3");
}

/// A yield produces its result inside the generator. Completion uses
/// the exact resuming method's realm, including a borrowed return.
#[test]
fn generator_result_contexts() {
    let host = Services::default();
    let realm = host.start(&Policy::default());
    check(
        &realm,
        r"
        let g = create();
        function* local() { yield 17; return 19 }
        const remote = g.eval('(function* () { yield 17; return 19 })');
        function verify(make, methods, inner, outer) {
            const x = make(), y = make();
            const a = methods.next.call(x);
            const b = methods.next.call(x);
            const c = x.next();
            y.next();
            const d = methods.return.call(y, 73);
            const proto = Object.getPrototypeOf;
            return !a.done && a.value === 17 && proto(a) === inner &&
                b.done && b.value === 19 && proto(b) === outer &&
                c.done && c.value === undefined && proto(c) === inner &&
                d.done && d.value === 73 && proto(d) === outer;
        }
        verify(remote, local(), g.Object.prototype, Object.prototype) &&
        verify(local, remote(), Object.prototype, g.Object.prototype)
    ",
    );
}

/// A proxy revoked before enqueueing uses the enqueueing realm. Revocation
/// after enqueueing preserves the target's realm, including dormant then
/// and catch handlers, thenables, bound proxies and borrowed methods.
#[test]
fn revoked_job_realm() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let realm = host.start(&policy);
        check(
            &realm,
            r"
                let other=create(), third=create();
                let seen=[];
                function failure(code, ctor) {
                    return e => seen.push(e instanceof ctor ? code : -code)
                }
                let early=Proxy.revocable(other.Function(''),{});
                let afterwards=Proxy.revocable(other.Function(''),{});
                let pending=third.Promise.withResolvers();
                let late=third.Promise.withResolvers();
                let handlers=[early.proxy,afterwards.proxy.bind(null)];
                pending.promise.then(handlers[0]).catch(failure(1,third.TypeError));
                pending.promise.then(handlers[1]).catch(failure(2,other.TypeError));
                late.promise.catch(handlers[1]).catch(failure(3,third.TypeError));
                early.revoke();
                pending.resolve(11);
                afterwards.revoke();
                late.reject(12);
                let adopted=Proxy.revocable(other.Function(''),{});
                third.Promise.resolve({then:adopted.proxy}).catch(failure(4,other.TypeError));
                adopted.revoke();
                third.Promise.resolve({then:adopted.proxy}).catch(failure(5,third.TypeError));
                let done=other.Promise.resolve(1);
                third.Promise.prototype.then.call(done,handlers[0]).catch(failure(6,third.TypeError));
                let live=Proxy.revocable(other.Function(''),{});
                Promise.resolve().then(live.proxy).catch(failure(7,other.TypeError));
                live.revoke();
                seen.length===0;
            ",
        );
        for _ in 0..7 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        check(&realm, "seen.length===0");
        for _ in 0..7 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        check(&realm, "seen.join(',')==='1,2,3,4,5,6,7'");
    }
}

/// Strict tail calls can retire a frame in another realm. Forwarding
/// through a borrowed apply, a proxy and a bound function keeps the final
/// callee's globals and error prototypes without reviving a retired caller.
#[test]
fn tail_calls_restore_the_remaining_caller() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Frames, Limit::Finite(5));
        let host = Services::default();
        let realm = host.start(&policy);
        check(
            &realm,
            r#"
            'use strict';
            let g = create(), foreign;
            function local(n) {
                if (!n) return globalThis;
                return foreign(n - 1)
            }
            g.local = local;
            foreign = g.Function('n', '"use strict"; if (!n) return globalThis; return local(n-1)');
            local(70) === globalThis && local(71) === g
        "#,
        );
        check(
            &realm,
            r#"
            g.forward = Reflect.apply;
            g.local = new Proxy(local.bind(null), {});
            foreign = g.Function('n', '"use strict"; if (!n) throw new TypeError(); return forward(local,null,[n-1])');
            let result;
            try { local(71) }
            catch (e) { result = Object.getPrototypeOf(e) === g.TypeError.prototype }
            result && local(70) === globalThis && Object.getPrototypeOf([]) === Array.prototype
        "#,
        );
    }
}

/// Notify and timeout settle a foreign wait in its resolver's realm. A
/// handler revoked only after settlement keeps the target's realm.
#[test]
fn atomic_wait_reaction_realms() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        host.clock.set(0);
        let realm = host.start(&policy);
        check(
            &realm,
            r"
            const other = create();
            const view = new Int32Array(new SharedArrayBuffer(4));
            const early = Proxy.revocable(() => 0, {});
            const late = Proxy.revocable(() => 0, {});
            let trace = '';
            function watch(wait) {
                const p = wait.value;
                p.then(x => { trace += x });
                p.then(early.proxy).catch(e => {
                    trace += Object.getPrototypeOf(e) === other.TypeError.prototype ? 'F' : '?';
                });
                p.then(late.proxy).catch(e => {
                    trace += Object.getPrototypeOf(e) === TypeError.prototype ? 'L' : '?';
                });
                return wait.async && Object.getPrototypeOf(wait) === other.Object.prototype &&
                    Object.getPrototypeOf(p) === other.Promise.prototype;
            }
            const first = watch(other.Atomics.waitAsync(view, 0, 0));
            const second = watch(other.Atomics.waitAsync(view, 0, 0, 1));
            early.revoke();
            first && second && Atomics.notify(view, 0, 1) === 1
            ",
        );
        assert_eq!(run(realm.poll_timeout()).unwrap(), Timeout::PendingAt(1));
        host.clock.set(1);
        assert_eq!(run(realm.poll_timeout()).unwrap(), Timeout::Fired);
        check(&realm, "late.revoke(); trace === ''");
        for _ in 0..6 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        check(&realm, "trace === 'oktimed-out'");
        for _ in 0..4 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        check(&realm, "trace === 'oktimed-outFLFL'");
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// A borrowed disposeAsync creates its own realm's intrinsic Promise and
/// suppresses in its own realm after a guest callback and an await.
#[test]
fn async_stack_realm() {
    let host = Services::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = host.start(&policy);
        check(
            &realm,
            r"
            const other = create(), stack = new AsyncDisposableStack();
            const method = other.AsyncDisposableStack.prototype.disposeAsync;
            let caught, wrong, receiver;
            const x = {[Symbol.asyncDispose]() {receiver = this; throw 7;}};
            stack.use(x);
            stack.defer(() => other.Promise.reject(3));
            const result = method.call(stack);
            result.catch(e => {caught = e;});
            method.call(new DisposableStack()).catch(e => {wrong = e;});
            stack.disposed && result instanceof other.Promise && !(result instanceof Promise) &&
                receiver === undefined && caught === undefined && wrong === undefined
        ",
        );
        for _ in 0..3 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        check(
            &realm,
            r"
            receiver === x && wrong instanceof other.TypeError &&
                caught instanceof other.SuppressedError && caught.error === 7 &&
                caught.suppressed === 3
        ",
        );
    }
}

/// The old resource record lacks the registering realm of a sync wrapper.
/// Decline that ambiguous operation before invoking a borrowed fallback.
#[test]
fn ambiguous_disposal_realm() {
    let host = Services::default();
    let code = program(
        r"
        const other = create(), stack = new AsyncDisposableStack();
        other.AsyncDisposableStack.prototype.use.call(stack, {
            [Symbol.dispose]() { throw 1; }
        });
        try { stack.disposeAsync(); } catch (e) { throw 2; }
        ",
    );
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = host.start(&policy);
        assert!(matches!(
            run(realm.execute(&code)),
            Err(ExecutionError::Fault(Fault::Unsupported))
        ));
    }
}

fn limited_calls(source: &str) {
    let host = Services {
        call_limit: Some(3),
        ..Services::default()
    };
    let realm = host.start(&Policy::default());
    check(
        &realm,
        r"
        const other = create();
        function attempt(f, construct) {
            try { if (construct) new f(); else f(); }
            catch (e) { return e; }
        }
        function atLimit(f, construct) {
            const e = attempt(f, construct);
            return e;
        }
        other.RangeError !== RangeError
    ",
    );
    check(&realm, source);
}

/// A rejected native call has no callee realm. A throw inside an admitted
/// built-in still belongs to that built-in's realm.
#[test]
fn rejected_native_call_realm() {
    limited_calls(
        r"
        const parse = other.JSON.parse;
        Object.getPrototypeOf(atLimit(parse, false)) === RangeError.prototype &&
        Object.getPrototypeOf(atLimit(other.Array, true)) === RangeError.prototype &&
        Object.getPrototypeOf(attempt(parse, false)) === other.SyntaxError.prototype
    ",
    );
}

/// The synthesized base constructor also enters its realm only after admission.
#[test]
fn rejected_base_constructor_realm() {
    limited_calls(
        r"
        const implicit = other.eval('(class {})');
        const explicit = other.eval('(class { constructor() {} })');
        Object.getPrototypeOf(atLimit(implicit, true)) === RangeError.prototype &&
        Object.getPrototypeOf(atLimit(explicit, true)) === RangeError.prototype &&
        new implicit() instanceof implicit
    ",
    );
}
