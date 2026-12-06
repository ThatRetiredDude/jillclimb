//! Restore isolated collection owners, cursors and references through the public API.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::convert::Infallible;

use host::{Local, run};
use jillclimb::{
    Atom, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, SnapshotError,
    SnapshotReader, SnapshotWriter, Value, compile,
};
use snapshot_examples::{Encoding, Output};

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

/// Fixed and variable-width streams retain aliases, weak keys, cleared
/// cursor positions and queued callbacks without changing fuel or memory.
#[test]
fn resume_collections() {
    let policy = Policy::default();
    let script = |source| run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let setup = script(
        "
        let k={}, m=new Map(), alias=m;
        m.set(k,1); m.set(8,2); let it=m.keys(); it.next();
        m.delete(8); m.set(9,3);
        let s=new Set([k]), cursor=s.values(); cursor.next();
        s.clear(); s.add(5);
        let w=new WeakMap(), weak=new WeakSet(), sym=Symbol('key');
        w.set(k,m); weak.add(sym);
        Promise.resolve(123n).then(v=>{alias.set(k,v); alias.set(8,v);});
    ",
    );
    let check = script(
        "
        m===alias && m.get(k)===123n && w.get(k)===m && weak.has(sym) &&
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
        assert!(matches!(
            run(Realm::restore(&Local, &policy, &checkpoint, &mut stream)),
            Err(SnapshotError::Invalid)
        ));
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
