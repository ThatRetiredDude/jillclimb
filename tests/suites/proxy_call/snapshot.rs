//! Active and revoked proxies through the public snapshot API.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;

use jillclimb::{
    Atom, Capability, CompileOptions, ExecutionError, ExtensionHost, ExtensionId, Fault, Host,
    HostBinding, HostDispatch, HostResult, Limit, Policy, Realm, Resource, SnapshotError,
    SnapshotReader, SnapshotRecordError, SnapshotWriter, Value, compile,
};
use jillclimb_host::{Local, run};
use jillclimb_snapshot_examples::{Encoding, Output};

struct Service;

impl Host for Service {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl ExtensionHost for Service {
    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (_, service, call) = request.into_parts();
        assert!(matches!(
            call.arguments(),
            [Value::Object(_), Value::Undefined, Value::Object(_)]
        ));
        Ok(Some(HostResult::Return(jillclimb::Immediate::Number(
            f64::from(service.index()),
        ))))
    }
}

jillclimb_host::implement_storage!(Service);

/// An outer proxy forwards to the same inner target and retained handler.
/// Revocation clears all aliases. A revoked constructor keeps its internal
/// eligibility, so argument evaluation precedes its `TypeError`.
#[test]
fn links_and_revocation() {
    let policy = Policy::default();
    let script = |s: &str| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    let setup = script(include_str!("snapshot_cases/links_and_revocation.js"));
    let active = script(include_str!("snapshot_cases/links_and_revocation_2.js"));
    let revoked = script(include_str!("snapshot_cases/links_and_revocation_3.js"));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        run(original.execute(&setup)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        let restore = |limits: &Policy| {
            run(Realm::restore(
                &Local,
                limits,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap()
        };
        let mut restricted = Policy::default();
        restricted.set(Resource::Frames, Limit::Finite(2));
        let limited = restore(&restricted);
        assert!(matches!(
            run(limited.execute(&active)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
        ));
        let loaded = restore(&policy);
        for realm in [&original, &loaded] {
            run(realm.execute(&active)).unwrap();
            let mut updated = Output::new(encoding);
            let after = realm.snapshot(&mut updated).unwrap();
            let resumed = run(Realm::restore(
                &Local,
                &policy,
                &after,
                &mut updated.input(),
            ))
            .unwrap();
            for state in [realm, &resumed] {
                assert_eq!(run(state.execute(&revoked)).unwrap(), Value::Boolean(true));
            }
        }
    }
}

/// A proxy used as a trap cannot carry a host grant across restore.
/// The embedder rebinds the original function by its trusted identity.
#[test]
fn host_trap_requires_rebinding() {
    let policy = Policy::default();
    let script = |s: &str| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    let setup = script(include_str!(
        "snapshot_cases/host_trap_requires_rebinding.js"
    ));
    let call = script(include_str!(
        "snapshot_cases/host_trap_requires_rebinding_2.js"
    ));
    for limits in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let original = Realm::new(&Service, &limits);
            let function = run(original.install(
                None,
                "grant",
                HostBinding::Function {
                    arity: 3,
                    service: ExtensionId::new(7),
                },
            ))
            .unwrap();
            let function = original.retain_object(function).unwrap();
            let Some(proxy) = run(original.execute_owned_object(&setup)).unwrap() else {
                panic!("missing trap")
            };
            let mut output = Output::new(encoding);
            let checkpoint = original.snapshot(&mut output).unwrap();
            assert_eq!(run(original.execute(&call)).unwrap(), Value::Number(7.0));
            let restore = || {
                run(Realm::restore(
                    &Service,
                    &limits,
                    &checkpoint,
                    &mut output.input(),
                ))
                .unwrap()
            };
            let denied = restore();
            assert!(matches!(
                run(denied.execute(&call)),
                Err(ExecutionError::Fault(Fault::MissingCapability(
                    Capability::Extension
                )))
            ));
            let allowed = restore();
            let service = Some(ExtensionId::new(13));
            let proxy = allowed
                .restored_object(checkpoint.object(proxy.key()).unwrap())
                .unwrap();
            let function = allowed
                .restored_object(checkpoint.object(function.key()).unwrap())
                .unwrap();
            assert!(matches!(
                allowed.bind_function(allowed.object_handle(&proxy).unwrap(), service),
                Err(ExecutionError::Fault(Fault::InvalidState))
            ));
            allowed
                .bind_function(allowed.object_handle(&function).unwrap(), service)
                .unwrap();
            assert_eq!(run(allowed.execute(&call)).unwrap(), Value::Number(13.0));
        }
    }
}

/// An active proxy's brand cannot grant or remove constructor eligibility.
/// Invalid references, revoker links and ordinary proxy slots are rejected.
#[test]
fn malformed_links() {
    let policy = Policy::permissive();
    let setup = run(compile(
        &Local,
        include_str!("snapshot_cases/malformed_links.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        let Value::Object(proxy) = run(realm.execute(&setup)).unwrap() else {
            panic!("missing proxy")
        };
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let mut atoms = Vec::new();
        let mut input = output.input();
        while let Some(atom) = input.read().unwrap() {
            atoms.push(atom);
        }
        let at = atoms
            .windows(8)
            .position(|row| {
                matches!(
                    row,
                    [
                        Atom::U8(4),
                        Atom::U8(1),
                        Atom::U8(0),
                        Atom::U8(82),
                        Atom::U8(2),
                        Atom::U8(1),
                        Atom::U32(_),
                        Atom::U32(_)
                    ]
                )
            })
            .unwrap();
        let revoke = atoms
            .windows(3)
            .position(|row| row == [Atom::U8(83), Atom::U8(1), Atom::U32(proxy.index())])
            .unwrap();
        let prop = atoms
            .windows(2)
            .position(|row| row == [Atom::U8(5), Atom::U32(proxy.index() + 1)])
            .unwrap();
        let reference = Some(SnapshotRecordError::Reference);
        for (index, replacement, cause) in [
            (at + 1, Atom::U8(0), None),
            (at + 4, Atom::U8(0), reference),
            (at + 4, Atom::U8(1), None),
            (at + 4, Atom::U8(3), None),
            (at + 5, Atom::U8(2), Some(SnapshotRecordError::Flag)),
            (at + 6, Atom::U32(proxy.index()), reference),
            (at + 6, atoms[at + 7], None),
            (at + 7, Atom::U32(u32::MAX), reference),
            (at + 7, Atom::U32(0), reference),
            (revoke + 2, Atom::U32(proxy.index() - 1), reference),
            (prop + 1, Atom::U32(proxy.index()), None),
        ] {
            let mut corrupt = Output::new(encoding);
            for (i, atom) in atoms.iter().copied().enumerate() {
                corrupt
                    .write(if i == index { replacement } else { atom })
                    .unwrap();
            }
            for ceiling in [Policy::default(), Policy::permissive()] {
                let error = run(Realm::restore(
                    &Local,
                    &ceiling,
                    &checkpoint,
                    &mut corrupt.input(),
                ))
                .err()
                .unwrap();
                if let Some(expected) = cause {
                    let source = std::error::Error::source(&error).unwrap();
                    assert_eq!(
                        source.downcast_ref::<SnapshotRecordError>(),
                        Some(&expected)
                    );
                }
                let correct = match cause {
                    Some(expected) => matches!(error, SnapshotError::Record(e) if e == expected),
                    None => matches!(error, SnapshotError::Invalid),
                };
                assert!(
                    correct,
                    "atom {index} replaced with {replacement:?} gave {error:?}"
                );
            }
        }
        run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
    }
}

/// A target can store its own proxy in a private field. The proxy itself
/// never acquires that brand, and private reads invoke no public traps.
#[test]
fn private_brand_and_alias() {
    let policy = Policy::default();
    let script = |s: &str| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    let setup = script(include_str!("snapshot_cases/private_brand_and_alias.js"));
    let check = script(include_str!("snapshot_cases/private_brand_and_alias_2.js"));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        run(original.execute(&setup)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for realm in [&original, &restored] {
            assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
        }
    }
}

/// A derived constructor can add a private field directly to a proxy.
/// Neither revocation nor restore drops the field or a captured new.target.
#[test]
fn stamped_proxy() {
    let base = Policy::default();
    let script = |s: &str| run(compile(&Local, s, CompileOptions::default(), &base)).unwrap();
    let setup = script(include_str!("snapshot_cases/stamped_proxy.js"));
    let revoke = script(include_str!("snapshot_cases/stamped_proxy_2.js"));
    let check = script(include_str!("snapshot_cases/stamped_proxy_3.js"));
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let original = Realm::new(&Local, &policy);
            assert_eq!(run(original.execute(&setup)).unwrap(), Value::Boolean(true));
            let mut output = Output::new(encoding);
            let checkpoint = original.snapshot(&mut output).unwrap();
            let restored = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut output.input(),
            ))
            .unwrap();
            for realm in [&original, &restored] {
                assert_eq!(run(realm.execute(&revoke)).unwrap(), Value::Boolean(true));
                let mut output = Output::new(encoding);
                let checkpoint = realm.snapshot(&mut output).unwrap();
                let copy = run(Realm::restore(
                    &Local,
                    &policy,
                    &checkpoint,
                    &mut output.input(),
                ))
                .unwrap();
                for state in [realm, &copy] {
                    assert_eq!(run(state.execute(&check)).unwrap(), Value::Boolean(true));
                }
            }
        }
    }
}

/// A collected checkpoint can retain just the proxy or just the cleared revoker.
#[test]
fn independent_revoked_objects() {
    let policy = Policy::default();
    let script = |s: &str| run(compile(&Local, s, CompileOptions::default(), &policy)).unwrap();
    let setup = script(include_str!(
        "snapshot_cases/independent_revoked_objects.js"
    ));
    let probe = script(include_str!(
        "snapshot_cases/independent_revoked_objects_2.js"
    ));
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let original = Realm::new(&Local, &policy);
        run(original.execute(&setup)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = original.snapshot(&mut output).unwrap();
        assert_eq!(run(original.execute(&probe)).unwrap(), Value::Boolean(true));
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert_eq!(run(restored.execute(&probe)).unwrap(), Value::Boolean(true));
    }
}
