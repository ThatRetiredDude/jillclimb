/// Saved script constructors still run without a Wasm service. They must
/// keep both sequence iterators private across migration and another save.
#[test]
fn historical_script_constructors() {
    use jillclimb::{ExecutionError, Fault, HandleId, Policy};
    use jillclimb_paired_realms::{PAIR_8, PAIR_9, PAIR_10, RESAVED_9};

    const SCRIPT_BINDING: HandleId = HandleId::new(1);
    let policy = Policy::permissive();
    let check = run(compile(
        &Local,
        include_str!("cases/historical_constructors.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    // Module requires the private buffer-source service even before it
    // converts options. The old alias must still lack that authority.
    let module = run(compile(
        &Local,
        include_str!("cases/legacy_module_alias.raw.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    // The last three streams persist this private script binding. Even
    // the prerelease v10 pair has no native methods backed by the grant.
    for (saved, binding) in [
        (PAIR_8, None),
        (PAIR_9, Some(SCRIPT_BINDING)),
        (PAIR_10, Some(SCRIPT_BINDING)),
        (RESAVED_9, Some(SCRIPT_BINDING)),
    ] {
        let (header, mut input) = saved.open();
        let realm = run(Realm::restore(&Local, &policy, &header, &mut input)).unwrap();
        assert_eq!(realm.used(Resource::Fuel).unwrap(), saved.fuel);
        if let Some(id) = binding {
            assert!(matches!(
                realm.claim_restored_extension(header.trusted_object(id), SERVICE, || Ok(())),
                Err(ExecutionError::Fault(Fault::InvalidState))
            ));
        }
        assert_eq!(run(realm.execute(&check)).unwrap(), Value::Boolean(true));
        let mut out = Output::new(Encoding::Fixed);
        let header = realm.snapshot(&mut out).unwrap();
        let resumed = run(Realm::restore(&Local, &policy, &header, &mut out.input())).unwrap();
        assert_eq!(run(resumed.execute(&check)).unwrap(), Value::Boolean(true));
        assert!(matches!(
            run(resumed.execute(&module)),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                jillclimb::Capability::Extension
            )))
        ));
    }
}
