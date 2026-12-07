//! Restore isolated collection owners, cursors and references through the public API.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::convert::Infallible;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Atom, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, SnapshotError,
    SnapshotReader, SnapshotRecordError, SnapshotWriter, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};

#[derive(Default)]
struct Stream {
    atoms: Vec<Atom>,
    cursor: usize,
}

impl SnapshotWriter for Stream {
    type Error = Infallible;
    fn write(&mut self, atom: Atom) -> Result<(), Self::Error> {
        self.atoms.push(atom);
        Ok(())
    }
}

impl SnapshotReader for Stream {
    type Error = Infallible;
    fn read(&mut self) -> Result<Option<Atom>, Self::Error> {
        let value = self.atoms.get(self.cursor).copied();
        self.cursor += 1;
        Ok(value)
    }
}

/// Both encodings preserve aliases, weak keys, live and exhausted cursors,
/// previously returned pairs and queued callbacks with the same charges.
#[test]
fn resume_collections() {
    let policy = Policy::default();
    let script = |source| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let setup = script(
        "
        let k={}, m=new Map(), alias=m;
        m.set(k,1); m.set(8,2); let it=m.keys(); it.next();
        let entries=m.entries(), first=entries.next().value;
        m.delete(8); m.set(9,3);
        let s=new Set([k]), cursor=s.values(); cursor.next();
        s.clear(); let ended=s.entries(); ended.next(); s.add(5);
        let w=new WeakMap(), weak=new WeakSet(), sym=Symbol('key');
        w.set(k,m); weak.add(sym);
        Promise.resolve(123n).then(v=>{alias.set(k,v); alias.set(8,v);});
    ",
    );
    let check = script(
        "
        let second=entries.next().value, third=entries.next().value;
        m===alias && m.get(k)===123n && w.get(k)===m && weak.has(sym) &&
        first[0]===k && first[1]===1 && second[0]===9 && second[1]===3 &&
        third[0]===8 && third[1]===123n && entries.next().done && ended.next().done &&
        it.next().value===9 && it.next().value===8 && it.next().done &&
        cursor.next().value===5 && cursor.next().done
    ",
    );
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let live = Realm::new(&Local, &policy);
        run(live.execute(&setup)).unwrap();
        let mut out = Output::new(encoding);
        let checkpoint = live.snapshot(&mut out).unwrap();
        let host = Local;
        let replay = run(Realm::restore(
            &host,
            &policy,
            &checkpoint,
            &mut out.input(),
        ))
        .unwrap();
        for realm in [&live, &replay] {
            assert!(run(realm.run_next_job()).unwrap());
            assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
        }
        let mut expected = Output::new(encoding);
        let before = live.snapshot(&mut expected).unwrap();
        let mut actual = Output::new(encoding);
        let after = replay.snapshot(&mut actual).unwrap();
        assert_eq!(expected.bytes(), actual.bytes());
        for &quota in Resource::ALL {
            assert_eq!(before.budget().used(quota), after.budget().used(quota));
        }
        let mut stricter = Policy::permissive();
        stricter.set(
            Resource::Fuel,
            Limit::Finite(checkpoint.budget().used(Resource::Fuel)),
        );
        let limited = run(Realm::restore(
            &host,
            &stricter,
            &checkpoint,
            &mut out.input(),
        ))
        .unwrap();
        assert!(matches!(
            run(limited.run_next_job()),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
        ));
    }
}

/// Corrupt references with valid-looking aliases, an iterator into a weak
/// table, an unrelated cursor, a registered weak key or a missing integer.
#[test]
fn reject_invalid_links() {
    use Atom::{U8, U32, U64};

    let policy = Policy::permissive();
    let script = |source| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    let setup = script(
        "
        let m=new Map(), start=m.keys(), n=new Map(), w=new WeakMap();
        let local=Symbol('local'), reg=Symbol.for('r');
        w.set(local,m); m.set(4,500n);
        let it=m.keys(); it.next(); reg;
    ",
    );
    let Value::Symbol(reg) = run(realm.execute(&setup)).unwrap() else {
        panic!()
    };
    let mut stream = Stream::default();
    let checkpoint = realm.snapshot(&mut stream).unwrap();
    let mut mutate = |prefix: &[Atom], replacement: u32| {
        let start = stream
            .atoms
            .windows(prefix.len())
            .position(|window| window == prefix)
            .unwrap();
        let field = start + prefix.len();
        let original = stream.atoms[field];
        assert!(matches!(original, U32(_)));
        stream.atoms[field] = U32(replacement);
        stream.cursor = 0;
        let result = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream));
        if prefix[0] == U8(37) {
            assert!(matches!(result, Err(SnapshotError::Invalid)));
        } else {
            assert!(matches!(
                result,
                Err(SnapshotError::Record(SnapshotRecordError::Reference))
            ));
        }
        stream.atoms[field] = original;
    };
    mutate(&[U8(36)], 1);
    mutate(&[U8(37)], 1);
    mutate(&[U8(37)], 2);
    mutate(&[U8(37), U32(0), U8(0), U8(2)], 3);
    mutate(&[U8(5), U32(2), U8(7)], reg.index());
    mutate(
        &[U8(5), U32(0), U8(4), U64(4f64.to_bits()), U8(1), U8(8)],
        u32::MAX,
    );
    stream.cursor = 0;
    let replay = run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)).unwrap();
    assert_eq!(
        run(replay.execute(&script(
            "w.get(local)===m && m.get(4)===500n && it.next().done && start.next().value===4"
        )))
        .unwrap(),
        Value::Boolean(true)
    );
}

/// Registrations survive snapshots, including per-token cutoffs, symbols,
/// reference aliases, integers and registrations belonging to other owners.
#[test]
fn restore_weak_identities_and_registrations() {
    let policy = Policy::default();
    let script = |source| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let setup = script(
        "
        let k={}, s=Symbol(), old=Symbol(), w=new WeakRef(k), v=new WeakRef(s);
        let a=new FinalizationRegistry(()=>{}), b=new FinalizationRegistry(()=>{});
        a.register(k,10,old); a.register(s,k,old); b.register(k,30,old);
        a.unregister(old); a.register(s,500n,k); a.register(k,v,s);
        a.register(s,k,s); a.unregister(s); a.register(s,50,s);
        a.register(k,s);
    ",
    );
    let check = script(
        "
        w.deref()===k && v.deref()===s && !a.unregister(old) && b.unregister(old)
          && !b.unregister(k) && a.unregister(k) && !a.unregister(k)
          && a.unregister(s) && !a.unregister(s) && !b.unregister(old)
    ",
    );
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let live = Realm::new(&Local, &policy);
        run(live.execute(&setup)).unwrap();
        let mut initial = Output::new(encoding);
        let checkpoint = live.snapshot(&mut initial).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut initial.input(),
        ))
        .unwrap();
        for realm in [&live, &restored] {
            assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
            assert!(!run(realm.run_next_job()).unwrap());
        }
        let mut first = Output::new(encoding);
        let mut second = Output::new(encoding);
        let a = live.snapshot(&mut first).unwrap();
        let b = restored.snapshot(&mut second).unwrap();
        assert_eq!(first.bytes(), second.bytes());
        for &limit in Resource::ALL {
            assert_eq!(a.budget().used(limit), b.budget().used(limit));
        }
    }
}

/// Reference and cell records reject wrong brands, forward captures,
/// registered symbols, missing integers and held targets before publication.
#[test]
fn reject_corrupt_weak_captures() {
    use Atom::{U8, U32};
    let policy = Policy::permissive();
    let realm = Realm::new(&Local, &policy);
    let script = |source| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let setup = script(
        "
        let k={}, s=Symbol(), bad=Symbol.for('registered');
        let w=new WeakRef(k), v=new WeakRef(s), f=()=>{};
        let r=new FinalizationRegistry(f), held=100n;
        r.register(k,w,s); r.register(s,held); r.register(k,5,s); r.unregister(s);
        let later=()=>{};
    ",
    );
    run(realm.execute(&setup)).unwrap();
    let id = |source| match run(realm.execute(&script(source))).unwrap() {
        Value::Object(value) => value.index(),
        Value::Symbol(value) => value.index(),
        Value::Undefined
        | Value::Null
        | Value::Boolean(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::BigInt(_) => panic!(),
    };
    let object = id("k");
    let symbol = id("s");
    let bad = id("bad");
    let wrapper = id("w");
    let registry = id("r");
    let cleanup = id("f");
    let later = id("later");
    let Value::BigInt(held) = run(realm.execute(&script("held"))).unwrap() else {
        panic!("expected the live held integer");
    };
    let mut stream = Stream::default();
    let cp = realm.snapshot(&mut stream).unwrap();
    let mut replace = |prefix: &[Atom], offset: usize, atoms: &[Atom]| {
        let mut matches = stream
            .atoms
            .windows(prefix.len())
            .enumerate()
            .filter(|(_, wrapper)| *wrapper == prefix);
        let start = matches.next().unwrap().0 + offset;
        assert!(matches.next().is_none());
        let range = start..start + atoms.len();
        let saved = stream.atoms[range.clone()].to_vec();
        assert!(matches!(saved.last(), Some(U32(_))));
        stream.atoms[range.clone()].copy_from_slice(atoms);
        stream.cursor = 0;
        let result = run(Realm::restore(&Local, &policy, &cp, &mut stream));
        if matches!(atoms, [U32(u32::MAX)]) {
            // The held integer must still name a live magnitude.
            assert!(matches!(
                result,
                Err(SnapshotError::Record(SnapshotRecordError::Reference))
            ));
        } else {
            assert!(matches!(result, Err(SnapshotError::Invalid)));
        }
        stream.atoms[range].copy_from_slice(&saved);
    };
    let mut mutate = |prefix: &[Atom], replace_at: usize, value| {
        replace(prefix, replace_at, &[U32(value)]);
    };
    mutate(&[U8(53), U8(6), U32(object)], 2, wrapper);
    mutate(&[U8(53), U8(7), U32(symbol)], 2, bad);
    mutate(&[U8(54), U32(cleanup)], 1, object);
    mutate(&[U8(54), U32(cleanup)], 1, later);
    let first = [
        U8(25),
        U32(registry),
        U8(1),
        U8(6),
        U32(object),
        U8(6),
        U32(wrapper),
        U8(1),
        U8(7),
        U32(symbol),
    ];
    mutate(&first, 1, wrapper);
    mutate(&first, 4, later);
    mutate(&first, 6, object);
    mutate(&first, 9, bad);
    mutate(
        &[U8(25), U32(registry), U8(1), U8(7), U32(symbol), U8(8)],
        6,
        u32::MAX,
    );
    let removed = [U8(25), U32(registry), U8(0), U8(7), U32(symbol)];
    mutate(&removed, 4, bad);

    // A live integer is valid as a held value. It has the same encoded
    // width as an object or symbol but cannot be a weak target or token.
    let integer = [U8(8), U32(held.index())];
    replace(&[U8(53), U8(6), U32(object)], 1, &integer);
    replace(&first, 3, &integer);
    replace(&first, 8, &integer);
    replace(&removed, 3, &integer);
    stream.cursor = 0;
    let replay = run(Realm::restore(&Local, &policy, &cp, &mut stream)).unwrap();
    assert_eq!(
        run(replay.execute(&script("w.deref()===k && !r.unregister(s)"))).unwrap(),
        Value::Boolean(true)
    );
}

/// Key conversion runs once per item and may replace the iterator methods.
/// Both consumers cache next, look up return at close and preserve the throw.
#[test]
fn restored_keys_change_iterator_methods() {
    let policy = Policy::default();
    let script = |source| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let setup = script(
        "
        const sym = Symbol('key'), reason = {};
        function make(group, fail) {
            let i = 0, trace = '';
            const it = {
                [Symbol.iterator]() { return this },
                next() {
                    if (++i === 4) return {done: true};
                    return {value: group ? i : [key, i]};
                },
                return() { trace += 'wrong' }
            };
            const key = {
                [Symbol.toPrimitive](hint) {
                    trace += hint + i;
                    it.next = null;
                    if (i !== 2) return sym;
                    if (!fail) return '__proto__';
                    Object.defineProperty(it, 'return', { get() {
                        trace += 'get';
                        return function() { if (this === it) trace += 'close'; throw 8; }
                    }});
                    throw reason;
                }
            };
            return () => {
                try {
                    const r = group ? Object.groupBy(it, () => key) : Object.fromEntries(it);
                    return !fail && trace === 'string1string2string3' && Object.hasOwn(r, '__proto__') &&
                        (group ? Object.getPrototypeOf(r) === null && r[sym].join() === '1,3' && r.__proto__[0] === 2
                               : Object.getPrototypeOf(r) === Object.prototype && r[sym] === 3 && r.__proto__ === 2);
                } catch (e) {
                    return fail && e === reason && trace === 'string1string2getclose';
                }
            };
        }
        const checks = [make(true, true), make(false, true), make(true, false), make(false, false)];
    ",
    );
    let check = script("checks.map(f => f()).join() === 'true,true,true,true'");
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let live = Realm::new(&Local, &policy);
        run(live.execute(&setup)).unwrap();
        let mut out = Output::new(encoding);
        let checkpoint = live.snapshot(&mut out).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut out.input(),
        ))
        .unwrap();
        for realm in [&live, &restored] {
            assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
        }
    }
}
