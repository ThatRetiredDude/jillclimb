//! Two host-chosen encodings for the same typed guest stream. Both use a
//! one-byte type tag and at most ten payload bytes per field.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::io::{Error, ErrorKind};

use host::{Local, run};
use jillclimb::{
    Atom, CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, SnapshotError,
    SnapshotReader, SnapshotWriter, Value, compile,
};

#[derive(Clone, Copy)]
enum Encoding {
    Fixed,
    Varint,
}

struct Output {
    encoding: Encoding,
    bytes: Vec<u8>,
}

impl Output {
    fn new(encoding: Encoding) -> Self {
        Self {
            encoding,
            bytes: Vec::new(),
        }
    }

    fn input(&self) -> Input<'_> {
        Input {
            encoding: self.encoding,
            bytes: &self.bytes,
        }
    }
}

impl SnapshotWriter for Output {
    type Error = TryReserveError;

    fn write(&mut self, atom: Atom) -> Result<(), Self::Error> {
        let (tag, mut n) = match atom {
            Atom::U8(n) => (1, u64::from(n)),
            Atom::U16(n) => (2, u64::from(n)),
            Atom::U32(n) => (4, u64::from(n)),
            Atom::U64(n) => (8, n),
        };
        self.bytes.try_reserve(11)?;
        self.bytes.push(tag);
        match self.encoding {
            Encoding::Fixed => self
                .bytes
                .extend_from_slice(&n.to_le_bytes()[..usize::from(tag)]),
            Encoding::Varint => {
                while n > 127 {
                    self.bytes.push(n.to_le_bytes()[0] | 0x80);
                    n >>= 7;
                }
                self.bytes.push(n.to_le_bytes()[0]);
            }
        }
        Ok(())
    }
}

struct Input<'a> {
    encoding: Encoding,
    bytes: &'a [u8],
}

impl Input<'_> {
    fn varint(&mut self) -> Result<u64, Error> {
        let mut n = 0;
        for shift in (0..64).step_by(7) {
            let (&b, rest) = self.bytes.split_first().ok_or(ErrorKind::UnexpectedEof)?;
            self.bytes = rest;
            if (shift == 63 && b > 1) || (shift > 0 && b == 0) {
                return Err(ErrorKind::InvalidData.into());
            }
            n |= u64::from(b & 127) << shift;
            if b < 128 {
                return Ok(n);
            }
        }
        Err(ErrorKind::InvalidData.into())
    }
}

impl SnapshotReader for Input<'_> {
    type Error = Error;

    fn read(&mut self) -> Result<Option<Atom>, Error> {
        let Some((&tag, rest)) = self.bytes.split_first() else {
            return Ok(None);
        };
        self.bytes = rest;
        let n = match self.encoding {
            Encoding::Varint => self.varint()?,
            Encoding::Fixed => {
                let mut word = [0u8; 8];
                let dest = word
                    .get_mut(..usize::from(tag))
                    .ok_or(ErrorKind::InvalidData)?;
                let (data, rest) = self
                    .bytes
                    .split_at_checked(dest.len())
                    .ok_or(ErrorKind::UnexpectedEof)?;
                self.bytes = rest;
                dest.copy_from_slice(data);
                u64::from_le_bytes(word)
            }
        };
        let atom = match tag {
            1 => Atom::U8(n.try_into().map_err(|_| ErrorKind::InvalidData)?),
            2 => Atom::U16(n.try_into().map_err(|_| ErrorKind::InvalidData)?),
            4 => Atom::U32(n.try_into().map_err(|_| ErrorKind::InvalidData)?),
            8 => Atom::U64(n),
            _ => return Err(ErrorKind::InvalidData.into()),
        };
        Ok(Some(atom))
    }
}

/// Both formats resume with the original spent fuel and enforce tighter
/// ceilings. The new host and the protected checkpoint come from the caller.
#[test]
fn snapshots_resume_in_isolation() {
    let policy = Policy::default();
    let program = run(compile(
        &Local,
        "1 + 2 * 3;",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Number(7.0));
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let spent = checkpoint.budget().used(Resource::Fuel);
        assert!(spent > 0);
        let host = Local;
        let restored = run(Realm::restore(
            &host,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert_eq!(
            run(realm.execute(&program)).unwrap(),
            run(restored.execute(&program)).unwrap()
        );
        let before = realm.snapshot(&mut Output::new(encoding)).unwrap();
        let after = restored.snapshot(&mut Output::new(encoding)).unwrap();
        assert_eq!(
            before.budget().used(Resource::Fuel),
            after.budget().used(Resource::Fuel)
        );

        let mut stricter = Policy::permissive();
        stricter.set(Resource::Fuel, Limit::Finite(spent));
        let restricted = run(Realm::restore(
            &host,
            &stricter,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert!(matches!(
            run(restricted.execute(&program)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
        ));
        output.bytes.pop();
        assert!(matches!(
            run(Realm::restore(
                &host,
                &policy,
                &checkpoint,
                &mut output.input()
            )),
            Err(SnapshotError::Codec(_))
        ));
    }
}

/// The reader rejects unknown field widths, excess high bits and truncated,
/// overlong or non-minimal variable-length values.
#[test]
fn codecs_check_framing() {
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let atoms = [
            Atom::U8(255),
            Atom::U16(65535),
            Atom::U32(u32::MAX),
            Atom::U64(u64::MAX),
        ];
        let mut output = Output::new(encoding);
        for atom in atoms {
            output.write(atom).unwrap();
        }
        let mut input = output.input();
        for atom in atoms {
            assert_eq!(input.read().unwrap(), Some(atom));
        }
        assert_eq!(input.read().unwrap(), None);
    }
    for bytes in [
        &[3, 1][..],
        &[1, 0x80, 2],
        &[8, 0xff],
        &[8, 0x81, 0],
        &[8, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 2],
    ] {
        Input {
            encoding: Encoding::Varint,
            bytes,
        }
        .read()
        .unwrap_err();
    }
}

/// A bootstrapped heap round-trips its roots and lone surrogates. Snapshot
/// export is excluded during a host read, and replay consumes the same fuel.
#[test]
fn initialized_heap() {
    let policy = Policy::default();
    let program = run(compile(
        &Local,
        r"'\uD800test'",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        let Value::String(id) = run(realm.execute(&program)).unwrap() else {
            panic!("expected a guest string")
        };
        let mut data = Output::new(encoding);
        realm
            .with_string(id, |_| {
                assert!(matches!(
                    realm.snapshot(&mut data),
                    Err(SnapshotError::Busy)
                ));
            })
            .unwrap();
        let checkpoint = realm.snapshot(&mut data).unwrap();
        let host = Local;
        let restored = run(Realm::restore(
            &host,
            &policy,
            &checkpoint,
            &mut data.input(),
        ))
        .unwrap();
        for instance in [&realm, &restored] {
            assert_eq!(run(instance.execute(&program)).unwrap(), Value::String(id));
            instance
                .with_string(id, |units| assert_eq!(units, [0xd800, 116, 101, 115, 116]))
                .unwrap();
        }
        let mut original = Output::new(encoding);
        let before = realm.snapshot(&mut original).unwrap();
        let mut resumed = Output::new(encoding);
        let after = restored.snapshot(&mut resumed).unwrap();
        assert_eq!(original.bytes, resumed.bytes);
        for &resource in Resource::ALL {
            assert_eq!(
                before.budget().used(resource),
                after.budget().used(resource)
            );
        }
    }
}

/// Restore a populated heap using a small native stack. Guest depth must
/// remain in metered storage even when debug builds retain large futures.
#[test]
fn restore_on_small_stack() {
    let policy = Policy::default();
    let program = run(compile(
        &Local,
        "function f(n){return n+1;} Promise.resolve(1).then(f); 'restored'",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let realm = Realm::new(&Local, &policy);
    let Value::String(id) = run(realm.execute(&program)).unwrap() else {
        panic!("expected string");
    };
    let mut output = Output::new(Encoding::Varint);
    let checkpoint = realm.snapshot(&mut output).unwrap();
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            restored
                .with_string(id, |units| {
                    assert!(units.iter().copied().eq("restored".encode_utf16()))
                })
                .unwrap();
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Restored lexical aliases name the same mutable object, but mutations
/// cannot escape the isolated instance or affect a second restore.
#[test]
fn aliases_survive_in_isolation() {
    let policy = Policy::default();
    let compile_script =
        |text| run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
    let setup = compile_script("let left = {}; let right = left; left.count = 41; right.count");
    let step = compile_script("right.count += 1; left.count");
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        assert_eq!(run(original.execute(&setup)).unwrap(), Value::Number(41.0));
        let mut data = Output::new(encoding);
        let checkpoint = original.snapshot(&mut data).unwrap();
        assert_eq!(run(original.execute(&step)).unwrap(), Value::Number(42.0));
        for _ in 0..2 {
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut data.input(),
            ))
            .unwrap();
            assert_eq!(run(restored.execute(&step)).unwrap(), Value::Number(42.0));
        }
        assert_eq!(run(original.execute(&step)).unwrap(), Value::Number(43.0));
    }
}

/// Restore ready and dormant reactions, observe the same drainage and fuel
/// and refuse to publish the staged queue if the destination disallows jobs.
#[test]
fn promise_reactions() {
    let policy = Policy::default();
    let setup = run(compile(
        &Local,
        "let task = Promise.resolve(21).then().then(); task",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        assert!(matches!(
            run(original.execute(&setup)),
            Ok(Value::Object(_))
        ));
        let mut data = Output::new(encoding);
        let checkpoint = original.snapshot(&mut data).unwrap();
        assert_eq!(checkpoint.budget().used(Resource::Jobs), 1);
        let mut restricted = Policy::permissive();
        restricted.set(Resource::Jobs, Limit::Finite(0));
        assert!(matches!(
            run(Realm::restore(
                &Local,
                &restricted,
                &checkpoint,
                &mut data.input()
            )),
            Err(SnapshotError::Fault(Fault::Exhausted(Resource::Jobs)))
        ));
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut data.input(),
        ))
        .unwrap();
        for instance in [&original, &restored] {
            assert!(run(instance.run_next_job()).unwrap());
            assert!(run(instance.run_next_job()).unwrap());
            assert!(!run(instance.run_next_job()).unwrap());
        }
        let mut output = Output::new(encoding);
        let before = original.snapshot(&mut output).unwrap();
        let mut resumed = Output::new(encoding);
        let after = restored.snapshot(&mut resumed).unwrap();
        assert_eq!(output.bytes, resumed.bytes);
        assert_eq!(
            before.budget().used(Resource::Fuel),
            after.budget().used(Resource::Fuel)
        );
    }
}

/// A queued callback from one retained program updates a constructor's
/// private binding from another. All aliases observe the restored binding.
#[test]
fn closure_jobs_across_programs() {
    let policy = Policy::default();
    let execute = |realm: &Realm<'_, Local>, text: &str| {
        let program = run(compile(&Local, text, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program)).unwrap()
    };
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        execute(
            &original,
            "function Counter(x){this.add=n=>x+=n;} const c=new Counter(40);",
        );
        execute(
            &original,
            "const step=c.add; let trace=0; Promise.resolve(1).then(step).then(n=>{trace=n;});",
        );
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        for resource in [
            Resource::SourceBytes,
            Resource::BytecodeBytes,
            Resource::VerifyWork,
        ] {
            let mut stricter = Policy::permissive();
            stricter.set(resource, Limit::Finite(0));
            assert!(matches!(
                run(Realm::restore(&Local,&stricter,&checkpoint,&mut output.input())),
                Err(SnapshotError::Fault(Fault::Exhausted(r))) if r == resource
            ));
        }
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for realm in [&original, &restored] {
            assert_eq!(execute(realm, "step === c.add"), Value::Boolean(true));
            assert!(run(realm.run_next_job()).unwrap());
            assert!(run(realm.run_next_job()).unwrap());
            assert!(!run(realm.run_next_job()).unwrap());
            assert_eq!(execute(realm, "trace"), Value::Number(41.0));
            assert_eq!(execute(realm, "c.add(1)"), Value::Number(42.0));
            assert_eq!(execute(realm, "step(1)"), Value::Number(43.0));
        }
        let mut before = Output::new(encoding);
        let mut after = Output::new(encoding);
        let a = original.snapshot(&mut before).unwrap();
        let b = restored.snapshot(&mut after).unwrap();
        assert_eq!(before.bytes, after.bytes);
        for &resource in Resource::ALL {
            assert_eq!(a.budget().used(resource), b.budget().used(resource));
        }
    }
}

/// All three links of a closure must resolve. An invalid scope,
/// function or program is terminal before any restored code can run.
#[test]
fn invalid_closure_references() {
    let policy = Policy::permissive();
    let original = Realm::new(&Local, &policy);
    let program = run(compile(
        &Local,
        "(n => n + 1)",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let Value::Object(id) = run(original.execute(&program)).unwrap() else {
        panic!("expected closure")
    };
    let mut output = Output::new(Encoding::Fixed);
    let checkpoint = original.snapshot(&mut output).unwrap();
    let mut input = output.input();
    let mut data = Vec::new();
    while let Some(atom) = input.read().unwrap() {
        data.push(atom);
    }
    let positions: Vec<_> = data
        .windows(4)
        .enumerate()
        .filter_map(|(at, atoms)| {
            matches!(
                atoms,
                [Atom::U8(12), Atom::U32(0), Atom::U32(0), Atom::U32(_)]
            )
            .then_some(at)
        })
        .collect();
    let [at] = positions.as_slice() else {
        panic!("expected one closure record")
    };
    for offset in 1..=3 {
        let mut bad = Output::new(Encoding::Varint);
        for (i, atom) in data.iter().enumerate() {
            bad.write(if i == at + offset {
                Atom::U32(u32::MAX)
            } else {
                *atom
            })
            .unwrap();
        }
        assert!(matches!(
            run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut bad.input()
            )),
            Err(SnapshotError::Invalid)
        ));
    }
    let valid = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut output.input(),
    ))
    .unwrap();
    assert_eq!(
        run(valid.call(id, Value::Undefined, &[Value::Number(2.0)])).unwrap(),
        Value::Number(3.0)
    );
}

/// Both formats retain one private module environment for live closures.
/// The destination can restrict module creation without resetting usage.
#[test]
fn module_captures() {
    let policy = Policy::default();
    let globals = run(compile(
        &Local,
        "let next, read;",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let options = CompileOptions {
        goal: jillclimb::Goal::Module,
        strict: false,
    };
    let module = run(compile(
        &Local,
        "export let value=41; next=step; read=()=>value; export function step(){return ++value;}",
        options,
        &policy,
    ))
    .unwrap();
    let next = run(compile(
        &Local,
        "next()",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let read = run(compile(
        &Local,
        "read()",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        run(original.execute(&globals)).unwrap();
        run(original.execute(&module)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        assert_eq!(checkpoint.budget().used(Resource::Modules), 1);
        let mut stricter = Policy::permissive();
        stricter.set(Resource::Modules, Limit::Finite(0));
        assert!(matches!(
            run(Realm::restore(
                &Local,
                &stricter,
                &checkpoint,
                &mut output.input()
            )),
            Err(SnapshotError::Fault(Fault::Exhausted(Resource::Modules)))
        ));
        stricter.set(Resource::Modules, Limit::Finite(1));
        let restored = run(Realm::restore(
            &Local,
            &stricter,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert_eq!(run(restored.execute(&next)).unwrap(), Value::Number(42.0));
        assert_eq!(run(original.execute(&read)).unwrap(), Value::Number(41.0));
        assert_eq!(run(original.execute(&next)).unwrap(), Value::Number(42.0));
        assert_eq!(run(restored.execute(&read)).unwrap(), Value::Number(42.0));
        assert!(matches!(
            run(restored.execute(&module)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Modules)))
        ));
    }
}
