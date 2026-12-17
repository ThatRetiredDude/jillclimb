//! Public restore of multiple ECMAScript globals in one running instance.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::error::Error;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use jillclimb::{
    Atom, Budget, Capability, Checkpoint, CompileOptions, ExecutionError, ExtensionHost,
    ExtensionId, Fault, Host, HostBinding, HostCall, HostResult, Limit, Policy, Realm, RealmSetup,
    Resource, SnapshotError, SnapshotReader, SnapshotRecordError, SnapshotWriter, Timeout, Value,
    compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Input, Output};

const CHILD: ExtensionId = ExtensionId::new(10);
const SIGNAL: ExtensionId = ExtensionId::new(11);
static SETUP: RealmSetup = RealmSetup::new(
    None,
    &[(
        "signal",
        HostBinding::Function {
            arity: 0,
            service: SIGNAL,
        },
    )],
);

#[derive(Default)]
struct Services {
    grant: AtomicBool,
    signals: AtomicU32,
    clock: jillclimb_host::ManualClock,
}

impl Services {
    fn start(&self, policy: &Policy) -> Realm<'_, Self> {
        self.grant.store(true, Relaxed);
        let realm = Realm::new(self, policy);
        run(realm.install(
            None,
            "child",
            HostBinding::Function {
                arity: 0,
                service: CHILD,
            },
        ))
        .unwrap();
        realm
    }
}

impl jillclimb::SecondaryRealmHost for Services {
    type Realms = jillclimb_host::ChildGrant;

    fn secondary_realms(&self) -> &Self::Realms {
        Self::Realms::select(self.grant.load(Relaxed))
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
        false
    }
}

impl jillclimb::ClockHost<TryReserveError> for Services {
    type Clock = jillclimb_host::ManualClock;

    fn clock(&self) -> &Self::Clock {
        &self.clock
    }
}

jillclimb_host::implement_storage!(Services; clock, realms, scripts);

impl ExtensionHost for Services {
    async fn extension(
        &self,
        id: ExtensionId,
        _: HostCall<'_, Self>,
    ) -> Result<Option<HostResult>, Self::Error> {
        if id == CHILD {
            return Ok(Some(HostResult::CreateRealm(&SETUP)));
        }
        assert_eq!(id, SIGNAL);
        self.signals.fetch_add(1, Relaxed);
        Ok(Some(HostResult::Return(Value::Number(42.0))))
    }
}

/// Simulate revocation by the final host callback before publication.
struct RevokeAtEnd<'a> {
    reader: Input<'a>,
    grant: &'a AtomicBool,
    failure: Option<io::ErrorKind>,
}

impl SnapshotReader for RevokeAtEnd<'_> {
    type Error = io::Error;

    fn read(&mut self) -> Result<Option<Atom>, Self::Error> {
        let value = self.reader.read()?;
        if value.is_none() {
            self.grant.store(false, Relaxed);
            if let Some(kind) = self.failure {
                return Err(kind.into());
            }
        }
        Ok(value)
    }
}

fn eval(
    realm: &Realm<'_, Services>,
    source: &str,
) -> Result<Value, ExecutionError<TryReserveError>> {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    run(realm.execute(&program))
}

fn atoms(out: &Output) -> Vec<Atom> {
    let mut reader = out.input();
    let mut fields = Vec::new();
    while let Some(field) = reader.read().unwrap() {
        fields.push(field);
    }
    fields
}

fn replace_atom(fields: &[Atom], encoding: Encoding, at: usize, replacement: Atom) -> Output {
    assert_ne!(fields[at], replacement);
    let mut image = Output::new(encoding);
    for (index, &field) in fields.iter().enumerate() {
        image
            .write(if index == at { replacement } else { field })
            .unwrap();
    }
    image
}

/// A borrowed async-generator method owns each request. A return at
/// yield awaits inside the body, while a cold return drains in the caller.
#[test]
fn borrowed_async_generator_requests() {
    let setup = r"
        let a = globalThis, b = child(), methods = (async function*(){})();
        let make = b.eval('(async function*(){yield 17})');
        let warm = make(), queued = make(), end = make(), cold = make();
        let trace = 0, checks = true;
        function gate(world) {
            let pair = world.Promise.withResolvers();
            Object.defineProperty(pair.promise, 'then', {
                get() { checks = false; throw 0 }
            });
            return pair;
        }
        function observe(p, caller, world, value, done, digit) {
            if (Object.getPrototypeOf(p) !== caller.Promise.prototype) checks = false;
            p.then(x => {
                trace = trace * 10 + digit;
                if (Object.getPrototypeOf(x) !== world.Object.prototype ||
                    x.value !== value || x.done !== done) checks = false;
            }, () => { checks = false });
        }
        let av = gate(a), bv = gate(b);
        observe(methods.next.call(warm), a, b, 17, false, 1);
        observe(methods.next.call(queued), a, b, 17, false, 2);
        observe(methods.return.call(queued, bv.promise), a, b, 29, true, 5);
        observe(methods.return.call(queued, bv.promise), a, b, 29, true, 9);
        observe(methods.next.call(end), a, b, 17, false, 3);
        observe(methods.return.call(cold, av.promise), a, a, 31, true, 7);
        observe(cold.next(), b, a, undefined, true, 8);
    ";
    let resume = r"
        observe(methods.return.call(warm, bv.promise), a, b, 29, true, 6);
        observe(methods.next.call(end), a, a, undefined, true, 4);
    ";
    let release = "bv.resolve(29); av.resolve(31);";
    let host = Services::default();
    let policy = Policy::default();
    for encoding in [None, Some(Encoding::Fixed), Some(Encoding::Varint)] {
        let mut realm = host.start(&policy);
        for (source, jobs, trace) in [
            (setup, 6, 123.0),
            (resume, 1, 1234.0),
            (release, 1, 1234.0),
            ("", 8, 123_456_789.0),
        ] {
            if !source.is_empty() {
                eval(&realm, source).unwrap();
            }
            if let Some(format) = encoding {
                let mut image = Output::new(format);
                let checkpoint = realm.snapshot(&mut image).unwrap();
                realm = run(Realm::restore(
                    &host,
                    &policy,
                    &checkpoint,
                    &mut image.input(),
                ))
                .unwrap();
            }
            for n in 0..jobs {
                assert!(run(realm.run_next_job()).unwrap(), "job {n} before {trace}");
            }
            assert_eq!(eval(&realm, "trace").unwrap(), Value::Number(trace));
            assert_eq!(eval(&realm, "checks").unwrap(), Value::Boolean(true));
        }
        assert!(!run(realm.run_next_job()).unwrap());
    }
}

/// Each adopt closure owns its proxy argument array, even if the list moves
/// before disposal in a third global.
#[test]
fn adopted_callback_realms() {
    adopted_callbacks("DisposableStack", "moved.dispose();", 1, "log === 'ba'");
}

/// The next adoption must enter its own registration realm after an await,
/// then return to the disposing realm to settle the outer promise.
#[test]
fn async_adopted_callback_realms() {
    adopted_callbacks(
        "AsyncDisposableStack",
        "let result = moved.disposeAsync();
         if (result instanceof owner.Promise) result.then(() => log += '!');",
        4,
        "log === 'ba!'",
    );
}

fn adopted_callbacks(name: &str, dispose: &str, jobs: usize, inspect: &str) {
    let setup = format!(
        r"
        const other = child(), owner = child(), stack = new {name}();
        let log = '';
        const callback = new Proxy(() => {{}}, {{
            apply(_, receiver, args) {{
                const realm = args[0] === 'a' ? globalThis : other;
                log += receiver === undefined && args.length === 1 &&
                    Object.getPrototypeOf(args) === realm.Array.prototype ? args[0] : '?';
            }}
        }});
        stack.adopt('a', callback);
        other.{name}.prototype.adopt.call(stack, 'b', callback.bind());
        const moved = owner.{name}.prototype.move.call(stack);
        Promise.resolve().then(() => {{ {dispose} }});
        stack.disposed && !moved.disposed
        "
    );
    compare_restored_jobs(&setup, jobs, inspect);
}

/// Revocation erases a callback's target after two jobs capture its
/// realm. A dormant reaction selects a different realm when it settles.
#[test]
fn captured_job_realms() {
    let setup = r"
        let a = child(), b = child(), log = '';
        let pending = a.Promise.withResolvers();
        let pair = Proxy.revocable(b.Object, {});
        let f = pair.proxy.bind(null);
        function failure(mark, owner) {
            return e => { log += Object.getPrototypeOf(e) === owner.TypeError.prototype ? mark : '!' };
        }
        a.Promise.resolve().then(f).catch(failure('A', b));
        a.Promise.resolve({then: f}).catch(failure('B', b));
        pending.promise.then(f).catch(failure('C', a));
        pair.revoke();
        Promise.resolve().then(() => pending.resolve(1));
        a.Promise.resolve(11).then().then(n => { log += n === 11 ? 'P' : '!' });
        log === ''
    ";
    compare_restored_jobs(setup, 9, "log === 'ABPC'");
}

/// Without a handler the capability callback runs directly. Its proxy trap
/// must not receive an argument array from the foreign source promise.
#[test]
fn handlerless_reaction_realms() {
    let setup = r"
        let source = child(), other = child(), log = '';
        function attach(p, world, rejected, bound = false) {
            function callback(mark, owner) {
                let proxy = new owner.Proxy(source.Object, {
                    apply(_, receiver, args) {
                        log += receiver === undefined && args.length === 1 &&
                            Object.getPrototypeOf(args) === owner.Array.prototype
                            ? mark + args[0] : '!';
                    }
                });
                return bound ? owner.Function.prototype.bind.call(proxy, undefined) : proxy;
            }
            p.constructor = { [Symbol.species]: function(executor) {
                executor(callback('F', rejected ? source : world),
                         callback('R', rejected ? world : source));
            } };
            // The opposite arm can have a handler in a different realm.
            const unused = bound ? source.Object : undefined;
            world.Promise.prototype.then.call(p,
                rejected ? unused : undefined, rejected ? undefined : unused);
        }
        attach(source.Promise.resolve(1), globalThis, false);
        attach(source.Promise.reject(2), other, true);
        let a = source.Promise.withResolvers(), b = source.Promise.withResolvers();
        attach(a.promise, globalThis, false);
        attach(a.promise, other, false, true);
        attach(b.promise, other, true, true);
        attach(b.promise, globalThis, true);
        Promise.resolve().then(() => { a.resolve(3); b.reject(4) });
        log === ''
    ";
    compare_restored_jobs(setup, 7, "log === 'F1R2F3F3R4R4'");
}

/// Queued jobs retain aliased views and the callee realm across both codecs.
/// Resizing in a conversion changes live bounds without shifting a negative offset.
#[test]
fn borrowed_index_jobs() {
    let setup = r#"
        let other = child(), log = "", copies = [];
        function schedule(callee, owner, name) {
            let b = new owner.ArrayBuffer(4, {maxByteLength: 8});
            let view = new owner.Uint8Array(b, 1), alias = new owner.Uint8Array(b, 1, 3);
            view[2] = 7;
            Promise.resolve().then(() => {
                let index = { valueOf(){ log += name + "i"; b.resize(8); return -1.9; } };
                let value = { valueOf(){ log += name + "v"; return 42; } };
                let replace = callee.Uint8Array.prototype.with;
                let result = replace.call(view, index, value);
                if (Object.getPrototypeOf(result) !== callee.Uint8Array.prototype ||
                    Object.getPrototypeOf(result.buffer) !== callee.ArrayBuffer.prototype ||
                    result.length !== 3 || result[2] !== 42 || alias[2] !== 7 ||
                    view.buffer !== alias.buffer || result.buffer === alias.buffer)
                    throw "copy";
                let shrink = { valueOf(){ log += name + "s"; b.resize(0); return 11; } };
                let error;
                try { replace.call(alias, 0, shrink); }
                catch (e) { error = e; }
                if (!error || Object.getPrototypeOf(error) !== callee.RangeError.prototype)
                    throw "range";
                let start = { valueOf(){ log += name + "t"; return -2; } };
                if (callee.String.prototype.slice.call("X\ud800\udc00Y", start) !== "\udc00Y")
                    throw "slice";
                copies.push(result);
            }).catch(e => { log += "!" + String(e); });
        }
        schedule(globalThis, other, "A");
        schedule(other, globalThis, "B");
        log === ""
    "#;
    let inspect = "log === 'AiAvAsAtBiBvBsBt' && copies.length === 2 && \
                   copies[0][2] === 42 && copies[1][2] === 42";
    compare_restored_jobs(setup, 4, inspect);
}

/// A queued closure needs its retained code, `BigInt` key and shared identity
/// between two private buffer views after the stores and heap are restored.
#[test]
fn queued_job_updates_aliased_bigint_views() {
    let setup = r"
        let other = child(), key = 18446744073709551615n;
        let unsigned = new other.BigUint64Array(1);
        let signed = new BigInt64Array(unsigned.buffer);
        let values = new Map([[key, unsigned]]), calls = 0;
        signed[0] = -1n;
        function update(k) {
            return delta => {
                values.get(k)[0] += delta;
                calls++;
            };
        }
        Promise.resolve(2n).then(update(key));
        calls === 0 && unsigned[0] === key
    ";
    let inspect = r"
        calls === 1 && signed[0] === 1n && unsigned[0] === 1n &&
        unsigned.buffer === signed.buffer &&
        unsigned instanceof other.BigUint64Array &&
        values.get(18446744073709551615n) === unsigned
    ";
    compare_restored_jobs(setup, 1, inspect);
}

fn compare_restored_jobs(setup: &str, count: usize, inspect: &str) {
    let finish = |realm: &Realm<'_, Services>| {
        for _ in 0..count {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(eval(realm, inspect).unwrap(), Value::Boolean(true));
        let mut out = Output::new(Encoding::Fixed);
        (realm.snapshot(&mut out).unwrap(), out)
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let live = host.start(&policy);
        assert_eq!(eval(&live, setup).unwrap(), Value::Boolean(true));
        let images = [Encoding::Fixed, Encoding::Varint].map(|format| {
            let mut out = Output::new(format);
            (live.snapshot(&mut out).unwrap(), out)
        });
        let (completed, expected) = finish(&live);
        for (checkpoint, image) in images {
            let other = Services::default();
            other.grant.store(true, Relaxed);
            let restored = run(Realm::restore(
                &other,
                &policy,
                &checkpoint,
                &mut image.input(),
            ))
            .unwrap();
            let (after, output) = finish(&restored);
            assert!(
                output.bytes() == expected.bytes(),
                "restored jobs changed the final image"
            );
            assert_eq!(after.budget().policy(), completed.budget().policy());
            for &resource in Resource::ALL {
                assert_eq!(
                    after.budget().used(resource),
                    completed.budget().used(resource)
                );
            }
        }
    }
}

/// Cross-realm guest references, distinct intrinsic tables and suspended
/// closures must retain their owners after restore through either codec.
#[test]
fn crossed_state() {
    let setup = r#"
        let a=child(), b=child(), item=new a.String('ab');
        let aliased=new b.WeakRef(item), contents=new a.Uint8Array(4);
        let view=new b.DataView(contents.buffer);
        let key=a.Symbol.for('key');
        b[key]=item;
        let fn=a.Function('let n=0; return () => [globalThis, ++n]')();
        let gen=b.eval('(function*(){ yield 1; return globalThis })()');
        new a.RegExp('(p)').exec('p');
        new b.RegExp('(q)').exec('q');
        let mapped=a.Function('x', 'return [arguments, ()=>x]')(item);
        let strict=b.Function('x', '"use strict"; return arguments')(item);
        view.setUint8(1,27);
        fn()[1] === 1 && gen.next().value === 1
    "#;
    let inspect = r"
        let pair=fn(), last=gen.next();
        view.setUint8(0,12);
        mapped[0][0]=strict;
        let poison=false;
        try { strict.callee; } catch(e) { poison=e instanceof b.TypeError; }
        poison && mapped[1]()===strict && strict[0]===item &&
        pair[0]===a && pair[1]===2 && pair instanceof a.Array &&
        last.done && last.value===b && last instanceof b.Object &&
        aliased instanceof b.WeakRef && aliased.deref()===item &&
        item instanceof a.String && String(item)==='ab' &&
        key===Symbol.for('key') && b[key]===item &&
        contents instanceof a.Uint8Array && view instanceof b.DataView &&
        view.buffer===contents.buffer && view.buffer instanceof a.ArrayBuffer &&
        contents[0]===12 && contents[1]===27 &&
        a.RegExp.$1==='p' && b.RegExp.$1==='q'
    ";
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let live = host.start(&policy);
        assert_eq!(eval(&live, setup).unwrap(), Value::Boolean(true));
        for format in [Encoding::Fixed, Encoding::Varint] {
            let mut out = Output::new(format);
            let checkpoint = live.snapshot(&mut out).unwrap();
            let other = Services::default();
            other.grant.store(true, Relaxed);
            let restored = run(Realm::restore(
                &other,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            assert_eq!(eval(&restored, inspect).unwrap(), Value::Boolean(true));
        }
        assert_eq!(eval(&live, inspect).unwrap(), Value::Boolean(true));
    }
}

/// Restore needs a current secondary grant, including at end of input.
/// Aliases of a secondary service stay unbound until explicitly rebound.
#[test]
fn authority_at_admission_and_publication() {
    let policy = Policy::permissive();
    let host = Services::default();
    let realm = host.start(&policy);
    let Value::Object(id) = eval(&realm, "let g=child(), alias=g.signal; alias").unwrap() else {
        panic!("expected child service");
    };
    let mut out = Output::new(Encoding::Fixed);
    let checkpoint = realm.snapshot(&mut out).unwrap();
    let other = Services::default();
    for grant in [false, true] {
        other.grant.store(grant, Relaxed);
        let mut reader = RevokeAtEnd {
            reader: out.input(),
            grant: &other.grant,
            failure: None,
        };
        let error = run(Realm::restore(&other, &policy, &checkpoint, &mut reader));
        assert!(matches!(
            error,
            Err(SnapshotError::Fault(Fault::MissingCapability(
                Capability::SecondaryRealms
            )))
        ));
        assert!(!other.grant.load(Relaxed));
    }
    other.grant.store(true, Relaxed);
    let denied = run(Realm::restore(
        &other,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    assert!(matches!(
        eval(&denied, "alias()"),
        Err(ExecutionError::Fault(Fault::MissingCapability(
            Capability::Extension
        )))
    ));
    let allowed = run(Realm::restore(
        &other,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    let id = allowed.trusted_restored_object(id).unwrap();
    allowed.bind_function(id, Some(SIGNAL)).unwrap();
    assert_eq!(
        eval(
            &allowed,
            "alias===g.signal && alias()===42 && g.signal()===42"
        )
        .unwrap(),
        Value::Boolean(true)
    );
    assert_eq!(other.signals.load(Relaxed), 2);
    assert_eq!(host.signals.load(Relaxed), 0);
}

/// A failing EOF callback can also revoke the secondary realm grant. Preserve
/// the codec error, require a fresh grant on retry and retain cross-realm aliases.
#[test]
fn failed_eof_precedes_final_grant_check() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let live = host.start(&policy);
        eval(&live, "let g=child(), held={ n: 40 }; g.link=held").unwrap();
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut out = Output::new(encoding);
            let saved = live.snapshot(&mut out).unwrap();
            let mut failing = RevokeAtEnd {
                reader: out.input(),
                grant: &host.grant,
                failure: Some(io::ErrorKind::InvalidData),
            };
            assert!(matches!(
                run(Realm::restore(&host, &policy, &saved, &mut failing)),
                Err(SnapshotError::Codec(error)) if error.kind() == io::ErrorKind::InvalidData
            ));
            assert!(matches!(
                run(Realm::restore(&host, &policy, &saved, &mut out.input())),
                Err(SnapshotError::Fault(Fault::MissingCapability(
                    Capability::SecondaryRealms
                )))
            ));
            host.grant.store(true, Relaxed);
            let retry = run(Realm::restore(&host, &policy, &saved, &mut out.input())).unwrap();
            assert_eq!(
                eval(&retry, "g.link.n++; g.link === held && held.n === 41").unwrap(),
                Value::Boolean(true)
            );
            assert_eq!(eval(&live, "g.link.n").unwrap(), Value::Number(40.0));
        }
    }
}

/// Generators, mapped parameters, poison accessors and Intl fallback
/// symbols must retain their owner across globals.
#[test]
fn malformed_realm_links() {
    let policy = Policy::permissive();
    let host = Services::default();
    let live = host.start(&policy);
    let source = r"
        let a=child(), b=child();
        let x=a.eval('(function*(){yield globalThis})()');
        let y=b.eval('(function*(){yield globalThis})()');
        let mapped=a.Function('n','return arguments')(1);
        let unmapped=b.Function('n=2','return arguments')(2);
        y.next().value===b
    ";
    assert_eq!(eval(&live, source).unwrap(), Value::Boolean(true));

    let mut out = Output::new(Encoding::Fixed);
    let checkpoint = live.snapshot(&mut out).unwrap();
    let fields = atoms(&out);
    let [Atom::U32(version), Atom::U8(1), ..] = *fields.as_slice() else {
        panic!("expected a secondary snapshot");
    };
    let mut owners = Vec::new();
    let mut argument_owners = Vec::new();
    let mut fallbacks = Vec::new();
    for (index, record) in fields.windows(6).enumerate() {
        // Secondary object, owning realm, extensibility, prototype, brand.
        if let [
            Atom::U8(91),
            Atom::U32(_),
            Atom::U8(1),
            Atom::U8(1),
            Atom::U32(_),
            Atom::U8(brand),
        ] = record
        {
            match *brand {
                40 => owners.push(index + 1),
                22 => argument_owners.push(index + 1),
                84 => fallbacks.push(index + 6),
                _ => {}
            }
        }
    }
    let [first, second] = *owners.as_slice() else {
        panic!("expected both generator records");
    };
    assert_ne!(fields[first], fields[second]);

    let &[mapped, unmapped] = argument_owners.as_slice() else {
        panic!("expected two arguments objects")
    };
    assert_ne!(fields[mapped], fields[unmapped]);

    // Immutable symbols with matching descriptions still have distinct owners.
    let &[left, right] = fallbacks.as_slice() else {
        panic!("expected two secondary Intl records")
    };
    assert_ne!(fields[left], fields[right]);

    for (at, value) in [
        (left, fields[right]),
        (right, fields[left]),
        (mapped, fields[unmapped]),
        (unmapped, fields[mapped]),
        (0, Atom::U32(version - 1)),
        (1, Atom::U8(0)),
        (1, Atom::U8(2)),
        (first, fields[second]),
        (second, fields[first]),
    ] {
        let changed = replace_atom(&fields, Encoding::Varint, at, value);
        let result = run(Realm::restore(
            &host,
            &policy,
            &checkpoint,
            &mut changed.input(),
        ));
        if at == 0 {
            assert!(matches!(result, Err(SnapshotError::Version)));
        } else if at == 1 {
            let expected = if value == Atom::U8(0) {
                SnapshotRecordError::RealmFlag
            } else {
                SnapshotRecordError::Flag
            };
            assert!(matches!(result, Err(SnapshotError::Record(error)) if error == expected));
        } else {
            assert!(
                matches!(result, Err(SnapshotError::Invalid)),
                "field {at}, error {:?}",
                result.err()
            );
        }
    }
    let retry = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    assert_eq!(
        eval(&retry, "x.next().value===a && y.next().done").unwrap(),
        Value::Boolean(true)
    );
}

/// Direct eval uses its caller's private brand even after restore.
/// Indirect eval in either realm has no access to those private names.
#[test]
fn private_names_follow_the_eval_caller() {
    let setup = r#"
        let g = child();
        let source = '(class { #n=7; read(x) { return eval("x.#n") } indirect(x) { return (0,eval)("x.#n") } })';
        let C = eval(source), D = g.eval(source);
        let p = new C(), q = new D();
        function throwsAs(f, proto) {
            try { f() } catch (e) { return Object.getPrototypeOf(e) === proto }
            return false
        }
    "#;
    let check = |realm: &Realm<'_, Services>| {
        for probe in [
            "p.read(p) === 7 && q.read(q) === 7",
            "throwsAs(() => p.read(q), TypeError.prototype)",
            "throwsAs(() => q.read(p), g.TypeError.prototype)",
            "throwsAs(() => p.indirect(p), SyntaxError.prototype)",
            "throwsAs(() => q.indirect(q), g.SyntaxError.prototype)",
        ] {
            assert_eq!(eval(realm, probe).unwrap(), Value::Boolean(true), "{probe}");
        }
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let live = host.start(&policy);
        eval(&live, setup).unwrap();
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut out = Output::new(encoding);
            let checkpoint = live.snapshot(&mut out).unwrap();
            let restored = run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            check(&restored);
        }
        check(&live);
    }
}

/// A foreign async closure retains its caller's live parameter map while
/// awaiting a shared-memory notification. Restore before and after queuing
/// the wakeup must preserve both the captured value and a detached index.
#[test]
fn borrowed_wait_and_mapped_parameter() {
    let setup = r#"
        let g = child(), view = new Int32Array(new SharedArrayBuffer(4));
        g.wait = g.Atomics.waitAsync(view, 0, 0).value;
        let make = g.Function("x", "return {args: arguments, read: () => x, task: (async () => [await wait, x])()}");
        let item = make(3), result;
        item.task.then(a => { result = a });
        item.args[0] = 5;
        item.read() === 5 && result === undefined
    "#;
    let wake = "item.args[0] = 7; delete item.args[0]; item.args[0] = 9;
        Atomics.notify(view, 0) === 1 && item.read() === 7 && result === undefined";
    let observe = "result[0] === 'ok' && result[1] === 7 &&
        item.args[0] === 9 && item.read() === 7 &&
        Object.getPrototypeOf(result) === g.Array.prototype &&
        Object.getPrototypeOf(item.task) === g.Promise.prototype";
    let finish = |realm: &Realm<'_, Services>, pending| {
        if pending {
            assert_eq!(eval(realm, wake).unwrap(), Value::Boolean(true));
        }
        for _ in 0..2 {
            assert!(run(realm.run_next_job()).unwrap());
        }
        assert!(!run(realm.run_next_job()).unwrap());
        assert_eq!(eval(realm, observe).unwrap(), Value::Boolean(true));
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let live = host.start(&policy);
        assert_eq!(eval(&live, setup).unwrap(), Value::Boolean(true));
        for pending in [true, false] {
            if !pending {
                assert_eq!(eval(&live, wake).unwrap(), Value::Boolean(true));
            }
            for format in [Encoding::Fixed, Encoding::Varint] {
                let mut out = Output::new(format);
                let checkpoint = live.snapshot(&mut out).unwrap();
                let copy = run(Realm::restore(
                    &host,
                    &policy,
                    &checkpoint,
                    &mut out.input(),
                ))
                .unwrap();
                finish(&copy, pending);
            }
        }
        finish(&live, false);
    }
}

/// Restore counts two generator requests, one timer and one ready reaction.
/// Firing replaces the timer with two reactions, taking one more slot.
#[test]
fn timeout_and_reactions_share_the_restored_job_limit() {
    let setup = r"
        let a = child(), b = child(), log = '';
        let view = new Int32Array(new SharedArrayBuffer(4));
        a.wait = a.Atomics.waitAsync(view, 0, 0, 2).value;
        let gen = a.eval('(async function*(){ yield wait })()');
        gen.next().then(r => { log += !r.done && r.value === 'timed-out' ? 'Y' : '!' });
        gen.next().then(r => { log += r.done ? 'D' : '!' });
        let pair = Proxy.revocable(b.Object, {});
        a.wait.then(pair.proxy).catch(e => { log += e instanceof a.TypeError ? 'A' : '!' });
        let ready = Promise.resolve().then(pair.proxy);
        ready.catch(e => { log += e instanceof b.TypeError ? 'B' : '!' });
        pair.revoke();
    ";
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Jobs, Limit::Finite(5));
        let host = Services::default();
        host.clock.set(40);
        let live = host.start(&policy);
        eval(&live, setup).unwrap();
        host.clock.set(42);
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut image = Output::new(encoding);
            let checkpoint = live.snapshot(&mut image).unwrap();
            assert_eq!(checkpoint.budget().used(Resource::Jobs), 4);
            let restore = |limit| {
                let mut tighter = policy.clone();
                tighter.set(Resource::Jobs, Limit::Finite(limit));
                run(Realm::restore(
                    &host,
                    &tighter,
                    &checkpoint,
                    &mut image.input(),
                ))
            };
            assert!(matches!(
                restore(3),
                Err(SnapshotError::Fault(Fault::Exhausted(Resource::Jobs)))
            ));
            assert!(matches!(
                run(restore(4).unwrap().poll_timeout()),
                Err(ExecutionError::Fault(Fault::Exhausted(Resource::Jobs)))
            ));
            let restored = restore(5).unwrap();
            assert_eq!(run(restored.poll_timeout()).unwrap(), Timeout::Fired);
            let fired = restored.snapshot(&mut Output::new(encoding)).unwrap();
            assert_eq!(fired.budget().used(Resource::Jobs), 5);
            for _ in 0..7 {
                assert!(run(restored.run_next_job()).unwrap());
            }
            assert!(!run(restored.run_next_job()).unwrap());
            assert_eq!(
                eval(&restored, "log === 'BYDA'").unwrap(),
                Value::Boolean(true)
            );
            let end = restored.snapshot(&mut Output::new(encoding)).unwrap();
            assert_eq!(end.budget().used(Resource::Jobs), 0);
        }
    }
}

/// A pending wait can share a foreign buffer, but its intrinsic resolver
/// belongs to the same realm as its promise, with or without a deadline.
#[test]
fn waiter_resolver_owners() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        host.clock.set(0);
        let live = host.start(&policy);
        eval(
            &live,
            "let a = child(), b = child(), view = new Int32Array(new SharedArrayBuffer(4));
             let first = a.Atomics.waitAsync(view, 0, 0).value;
             let second = b.Atomics.waitAsync(view, 0, 0, 1).value;",
        )
        .unwrap();
        let mut original = Output::new(Encoding::Fixed);
        let checkpoint = live.snapshot(&mut original).unwrap();
        assert_eq!(checkpoint.budget().used(Resource::Jobs), 1);
        let fields = atoms(&original);
        let mut owners = Vec::new();
        for (index, record) in fields.windows(7).enumerate() {
            // Secondary object header, then PromiseFunction::Resolve.
            if matches!(
                record,
                [
                    Atom::U8(91),
                    Atom::U32(_),
                    Atom::U8(1),
                    Atom::U8(1),
                    Atom::U32(_),
                    Atom::U8(15),
                    Atom::U8(0)
                ]
            ) {
                owners.push(index + 1);
            }
        }
        let [first, second] = *owners.as_slice() else {
            panic!("expected two secondary wait resolvers");
        };
        assert_ne!(fields[first], fields[second]);
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            for (at, replacement) in [(first, second), (second, first)] {
                let changed = replace_atom(&fields, encoding, at, fields[replacement]);
                let result = run(Realm::restore(
                    &host,
                    &policy,
                    &checkpoint,
                    &mut changed.input(),
                ));
                assert!(matches!(result, Err(SnapshotError::Invalid)));
            }
            let mut saved = Output::new(encoding);
            let checkpoint = live.snapshot(&mut saved).unwrap();
            let restored = run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap();
            let subscribe = "let events = ''; first.then(v => { events += v; });
                             second.then(v => { events += v; });
                             first instanceof a.Promise && second instanceof b.Promise &&
                             Atomics.notify(view, 0, 1) === 1";
            assert_eq!(eval(&restored, subscribe).unwrap(), Value::Boolean(true));
            host.clock.set(1);
            assert_eq!(run(restored.poll_timeout()).unwrap(), Timeout::Fired);
            assert!(run(restored.run_next_job()).unwrap());
            assert!(run(restored.run_next_job()).unwrap());
            assert!(!run(restored.run_next_job()).unwrap());
            assert_eq!(
                eval(&restored, "events === 'oktimed-out'").unwrap(),
                Value::Boolean(true)
            );
        }
    }
}

/// Each table and its global scope must refer back to one another.
/// Child closures and branded roots require the same owner as their scope or table.
#[test]
fn reciprocal_realm_links() {
    use Atom::{U8, U32};

    let setup = r"
        let a=child(), b=child();
        let f=a.eval('() => globalThis'), g=b.eval('() => globalThis');
        a.foreign=g;
        b.foreign=f;
    ";
    let inspect = "a.foreign()===b && b.foreign()===a";
    let policy = Policy::default();
    let host = Services::default();
    let live = host.start(&policy);
    let Value::Object(first) = eval(&live, setup).unwrap() else {
        panic!("expected the first realm's closure");
    };
    assert_eq!(eval(&live, inspect).unwrap(), Value::Boolean(true));

    let mut out = Output::new(Encoding::Fixed);
    let checkpoint = live.snapshot(&mut out).unwrap();
    let mut fields = atoms(&out);
    let mut tables = Vec::new();
    let mut functions = Vec::new();
    for (index, record) in fields.windows(6).enumerate() {
        match record {
            // Table marker and the start of the populated roots.
            [U8(90), U32(_), U8(0), U8(1), U32(_), U8(0)] => tables.push(index),
            // Secondary guest function. Code and scope follow the tag.
            [U8(91), U32(_), U8(1), U8(1), U32(_), U8(12)] => functions.push(index),
            _ => {}
        }
    }
    let [a, b] = *tables.as_slice() else {
        panic!("expected two secondary tables")
    };
    let [f, g] = *functions.as_slice() else {
        panic!("expected two secondary closures")
    };
    let global = [U8(16), fields[f + 1], U8(0)];
    let mut globals = fields.windows(3).enumerate();
    let (scope, _) = globals.find(|(_, record)| **record == global).unwrap();
    assert!(!globals.any(|(_, record)| record == global));
    for (at, replacement) in [
        (a + 1, U32(0)),             // Primary scope has no secondary table.
        (b + 1, fields[a + 1]),      // Duplicate global scope.
        (scope + 1, fields[g + 1]),  // Scope claims a different valid table.
        (scope + 2, U8(1)),          // Global scope has no function binding.
        (a + 4, fields[b + 4]),      // Same brand, foreign table.
        (a + 10, fields[a + 4]),     // Same owner, duplicate ordinary root.
        (a + 7, U32(first.index())), // Same owner, incorrect callable brand.
        (f + 1, U32(u32::MAX)),      // Nonexistent owner.
        (f + 1, fields[g + 1]),      // Valid owner, wrong captured realm.
        (f + 8, fields[g + 8]),      // Foreign capture, original owner.
    ] {
        let image = replace_atom(&fields, Encoding::Varint, at, replacement);
        let result = run(Realm::restore(
            &host,
            &policy,
            &checkpoint,
            &mut image.input(),
        ));
        if at == scope + 1 || (at == f + 1 && replacement == U32(u32::MAX)) {
            assert!(
                matches!(
                    result,
                    Err(SnapshotError::Record(SnapshotRecordError::Reference))
                ),
                "field {at}, error {:?}",
                result.err()
            );
        } else {
            assert!(
                matches!(result, Err(SnapshotError::Invalid)),
                "field {at}, error {:?}",
                result.err()
            );
        }
    }
    // A lexical child of the primary is valid in isolation, but cannot
    // stand in for a global already named by a secondary table.
    fields[scope] = U8(0);
    let lexical = replace_atom(&fields, Encoding::Varint, scope + 1, U32(0));
    assert!(matches!(
        run(Realm::restore(
            &host,
            &policy,
            &checkpoint,
            &mut lexical.input()
        )),
        Err(SnapshotError::Invalid)
    ));
    let restored = run(Realm::restore(
        &host,
        &policy,
        &checkpoint,
        &mut out.input(),
    ))
    .unwrap();
    assert_eq!(eval(&restored, inspect).unwrap(), Value::Boolean(true));
}

/// A finally block can suspend a cross-realm return. On restore the pending
/// value keeps its identity while completion uses the new resuming method's realm.
#[test]
fn generator_resumer_can_change_after_restore() {
    let setup = r"
        let a=child(), b=child();
        let make=a.eval('(function*(){ try { yield globalThis } finally { yield [globalThis] } })');
        let other=b.eval('(function*(){})');
        make.prototype=other.prototype;
        let gen=make(), here=(function*(){}).prototype;
        let start=gen.next();
        let parked=here.return.call(gen,b);
        Object.getPrototypeOf(start)===a.Object.prototype &&
        !start.done && start.value===a && !parked.done &&
        Object.getPrototypeOf(parked)===a.Object.prototype &&
        parked.value instanceof a.Array && parked.value[0]===a
    ";
    let finish = r"
        let result=gen.next(), completed=here.next.call(gen);
        result.done && result.value===b && Object.getPrototypeOf(result)===b.Object.prototype &&
        completed.done && completed.value===undefined && Object.getPrototypeOf(completed)===Object.prototype &&
        Object.getPrototypeOf(gen)===other.prototype
    ";
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let live = host.start(&policy);
        assert_eq!(eval(&live, setup).unwrap(), Value::Boolean(true));
        for format in [Encoding::Fixed, Encoding::Varint] {
            let mut out = Output::new(format);
            let checkpoint = live.snapshot(&mut out).unwrap();
            let restored = run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut out.input(),
            ))
            .unwrap();
            assert_eq!(eval(&restored, finish).unwrap(), Value::Boolean(true));
        }
        assert_eq!(eval(&live, finish).unwrap(), Value::Boolean(true));
    }
}

/// A saved charge mismatch and a tighter host ceiling fail separately.
/// Neither publishes a realm or prevents retry with the original checkpoint.
#[test]
fn inconsistent_accounting_and_exhaustion_have_distinct_causes() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Services::default();
        let live = host.start(&policy);
        eval(&live, "let keep=42").unwrap();
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut output = Output::new(encoding);
            let checkpoint = live.snapshot(&mut output).unwrap();
            let saved = checkpoint.budget();
            let mut inflated = Budget::new(saved.policy());
            for &resource in Resource::ALL {
                inflated
                    .charge(&host, resource, saved.used(resource))
                    .unwrap();
            }
            inflated.charge(&host, Resource::MemoryBytes, 1).unwrap();
            let bad = Checkpoint::from_trusted_parts(&host, &inflated, checkpoint.bytes()).unwrap();
            let Err(error) = run(Realm::restore(&host, &policy, &bad, &mut output.input())) else {
                panic!("mismatched memory charge published a realm");
            };
            let cause = SnapshotRecordError::Usage(Resource::MemoryBytes);
            assert!(matches!(error, SnapshotError::Record(record) if record == cause));
            assert_eq!(error.source().unwrap().downcast_ref(), Some(&cause));

            let mut tight = policy.clone();
            tight.set(Resource::MemoryBytes, Limit::Finite(0));
            assert!(matches!(
                run(Realm::restore(
                    &host,
                    &tight,
                    &checkpoint,
                    &mut output.input()
                )),
                Err(SnapshotError::Fault(Fault::Exhausted(
                    Resource::MemoryBytes
                )))
            ));
            let retry = run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            assert_eq!(eval(&retry, "keep").unwrap(), Value::Number(42.0));
            assert_eq!(eval(&live, "keep").unwrap(), Value::Number(42.0));
        }
    }
}

/// `ClassDefinitionEvaluation` supplies a built-in for the default constructor.
/// Only it enters the callee realm before reading `newTarget.prototype`.
#[test]
fn default_constructor_prototype_realm() {
    let setup = r"
        let owner = child();
        let implicit = owner.eval('(class { field = globalThis })');
        let explicit = owner.eval('(class { constructor() {} })');
        let reads = 0, parent;
        const get = new Proxy(function(){}, {
            apply(t, self, args) {
                reads++;
                parent = Object.getPrototypeOf(args);
                return null;
            }
        });
        const target = new Proxy(function(){}, {get});
        owner.Array !== Array
    ";
    let inspect = r"
        function revoked(ctor) {
            const pair = Proxy.revocable(function(){}, {
                get() { pair.revoke(); return null; }
            });
            try { Reflect.construct(ctor, [], pair.proxy); }
            catch (e) { return Object.getPrototypeOf(e); }
        }
        const a = Reflect.construct(implicit, [], target);
        const first = parent;
        const b = Reflect.construct(explicit, [], target);
        reads === 2 && first === owner.Array.prototype && parent === Array.prototype &&
        a.field === owner && Object.getPrototypeOf(a) === Object.prototype &&
        Object.getPrototypeOf(b) === Object.prototype &&
        revoked(implicit) === owner.TypeError.prototype && revoked(explicit) === TypeError.prototype
    ";
    compare_restored_jobs(setup, 0, inspect);
}
