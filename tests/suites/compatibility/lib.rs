//! Source corpus and trusted host metadata for frozen interpreter streams.
#![forbid(unsafe_code)]

use jillclimb::bytecode::BYTECODE_VERSION;
use jillclimb::{
    Budget, CapturedCheckpoint, Checkpoint, CompileOptions, Goal, HandleId, Policy, Program, Realm,
    Resource, SNAPSHOT_VERSION, StoredCheckpoint, Value, ValueHandle, compile,
};
use jillclimb_fixture_text::Text;
use jillclimb_host::{Local, run};
use jillclimb_snapshot::Encoder;

macro_rules! script {
    ($name:literal, $first:expr $(, $after:expr)?) => {
        Case {
            prefix: concat!($name, "/"),
            first: $first,
            source: include_str!(concat!("corpus/", $name, ".raw.js")),
            probes: &[include_str!(concat!("corpus/", $name, ".resume.js")) $(, $after)?],
            options: SCRIPT,
            drain_before_save: false,
        }
    };
}

const CHECK_JOBS: &str = include_str!("cases/check_jobs.js");

const SCRIPT: CompileOptions = CompileOptions {
    goal: Goal::Script,
    strict: false,
};

/// Each case starts with its real first writers, never the current version constants.
pub const CASES: &[Case] = &[
    Case {
        prefix: "",
        first: (26, 18),
        source: include_str!("setup.raw.js"),
        probes: &[
            include_str!("resume.js"),
            include_str!("cases/check_trace.js"),
        ],
        options: SCRIPT,
        drain_before_save: false,
    },
    Case {
        drain_before_save: true,
        ..script!("bindings", (26, 22))
    },
    script!("buffers", (26, 18), CHECK_JOBS),
    script!("builtins", (26, 18)),
    script!("callbacks", (26, 22), CHECK_JOBS),
    script!("capture_cost", (26, 22)),
    script!("cases/iterator_limits", (36, 25)),
    script!("cases/private_counter", (36, 25)),
    script!("collisions", (34, 24)),
    script!("continuations", (26, 18), CHECK_JOBS),
    Case {
        drain_before_save: true,
        ..script!("cursors", (26, 22), CHECK_JOBS)
    },
    script!("deferred", (34, 24)),
    script!("disposal", (35, 25)),
    script!("duration_styles", (29, 24)),
    script!("dynamic", (26, 18)),
    script!("formats", (26, 18)),
    script!("frame_groups", (29, 24)),
    script!("heap", (26, 18)),
    script!("indexed_names", (27, 23)),
    script!("indices", (34, 24)),
    script!("integer_keys", (38, 25)),
    script!("intl", (26, 18)),
    script!("iterators", (26, 18), CHECK_JOBS),
    script!("jobs", (26, 18), CHECK_JOBS),
    script!("language", (26, 18)),
    script!("legacy", (26, 18)),
    script!("links", (26, 18)),
    script!("mapped", (34, 24)),
    script!("mapped_gaps", (38, 25)),
    script!("numbers", (26, 18)),
    script!("patterns", (26, 18)),
    script!("precision", (26, 22)),
    script!("properties", (26, 18)),
    script!("ranked", (34, 24)),
    script!("retained", (26, 18)),
    script!("registers", (26, 18)),
    Case {
        drain_before_save: true,
        ..script!("staged", (26, 18), CHECK_JOBS)
    },
    Case {
        options: CompileOptions {
            strict: true,
            ..SCRIPT
        },
        ..script!("strict", (26, 18))
    },
    script!("styles", (26, 22)),
    script!("unit_argument", (27, 23)),
    script!("validation", (29, 24)),
    Case {
        prefix: "module/",
        first: (26, 18),
        source: include_str!("corpus/module.mjs"),
        probes: &[include_str!("corpus/module.resume.js")],
        options: CompileOptions {
            goal: Goal::Module,
            ..SCRIPT
        },
        drain_before_save: false,
    },
    Case {
        prefix: "module_rows/",
        first: (27, 23),
        source: include_str!("corpus/module_rows.mjs"),
        probes: &[include_str!("corpus/module_rows.resume.js")],
        options: CompileOptions {
            goal: Goal::Module,
            ..SCRIPT
        },
        drain_before_save: false,
    },
];

/// These realms need a host to recreate grants and stage the queue before saving.
pub const HOST_CASES: &[HostCase] = &[
    HostCase {
        name: "parameters",
        first: (26, 22),
        record: jillclimb_shared::record_parameters,
        restore: |saved, data| jillclimb_shared::restore_parameters(saved, data),
    },
    HostCase {
        name: "reused_name",
        first: (29, 24),
        record: jillclimb_shared::record_reused_name,
        restore: |saved, data| jillclimb_shared::restore_reused_name(saved, data),
    },
    HostCase {
        name: "protected",
        first: (26, 22),
        record: jillclimb_shared::record_protected,
        restore: |saved, data| jillclimb_shared::restore_protected(saved, data),
    },
    HostCase {
        name: "settled",
        first: (26, 22),
        record: jillclimb_imports::settled_record,
        restore: |saved, data| jillclimb_imports::settled_restore(saved, data),
    },
    HostCase {
        name: "waiting",
        first: (26, 22),
        record: jillclimb_imports::waiting_record,
        restore: |saved, data| jillclimb_imports::waiting_restore(saved, data),
    },
    HostCase {
        name: "history",
        first: (26, 22),
        record: jillclimb_imports::history_record,
        restore: |saved, data| jillclimb_imports::history_restore(saved, data),
    },
    HostCase {
        name: "growth",
        first: (26, 22),
        record: jillclimb_shared::record_growth,
        restore: |saved, data| jillclimb_shared::restore_growth(saved, data),
    },
    HostCase {
        name: "children",
        first: (26, 22),
        record: jillclimb_shared::record_children,
        restore: |saved, data| jillclimb_shared::restore_children(saved, data),
    },
    HostCase {
        name: "private",
        first: (26, 22),
        record: jillclimb_imports::private_record,
        restore: |saved, data| jillclimb_imports::private_restore(saved, data),
    },
    HostCase {
        name: "aliases",
        first: (26, 22),
        record: jillclimb_shared::record_aliases,
        restore: |saved, data| jillclimb_shared::restore_aliases(saved, data),
    },
    HostCase {
        name: "shared",
        first: (26, 22),
        record: jillclimb_shared::record,
        restore: |saved, data| jillclimb_shared::restore(saved, data),
    },
    HostCase {
        name: "imports",
        first: (26, 22),
        record: jillclimb_imports::record,
        restore: |saved, data| jillclimb_imports::restore(saved, data),
    },
    HostCase {
        name: "graph",
        first: (26, 22),
        record: jillclimb_imports::graph_record,
        restore: |saved, data| jillclimb_imports::graph_restore(saved, data),
    },
    HostCase {
        name: "mirrors",
        first: (34, 24),
        record: jillclimb_shared::record_mirrors,
        restore: |saved, data| jillclimb_shared::restore_mirrors(saved, data),
    },
    HostCase {
        name: "magnitudes",
        first: (34, 24),
        record: jillclimb_shared::record_magnitudes,
        restore: |saved, data| jillclimb_shared::restore_compact(saved, data),
    },
    HostCase {
        name: "compact",
        first: (34, 24),
        record: jillclimb_shared::record_compact,
        restore: |saved, data| jillclimb_shared::restore_compact(saved, data),
    },
    HostCase {
        name: "protected_local",
        first: (34, 24),
        record: || {
            let (checkpoint, data) =
                fixture(include_bytes!("fixtures/protected/realm-29-24.textproto"));
            jillclimb_shared::resave_protected(&checkpoint, data)
        },
        restore: |saved, data| jillclimb_shared::restore_protected(saved, data),
    },
    HostCase {
        name: "adapter",
        first: (34, 24),
        record: jillclimb_imports::adapter_record,
        restore: |saved, data| jillclimb_imports::adapter_restore(saved, data),
    },
    HostCase {
        name: "owned_roots",
        first: (36, 25),
        record: record_roots,
        restore: restore_roots,
    },
    HostCase {
        name: "host_methods",
        first: (37, 25),
        record: jillclimb_shared::record_host_methods,
        restore: |saved, data| jillclimb_shared::restore_host_methods(saved, data),
    },
    HostCase {
        name: "function_key",
        first: (37, 25),
        record: jillclimb_shared::record_function_key,
        restore: |saved, data| jillclimb_shared::restore_function_key(saved, data),
    },
];

pub struct HostCase {
    pub name: &'static str,
    pub first: (u32, u32),
    record: fn() -> (CapturedCheckpoint, Text),
    pub restore: fn(&StoredCheckpoint, &[u8]),
}

pub struct Case {
    pub prefix: &'static str,
    pub first: (u32, u32),
    pub source: &'static str,
    pub probes: &'static [&'static str],
    pub options: CompileOptions,
    drain_before_save: bool,
}

impl Case {
    /// The preview and main both used v24. Only these programs changed
    /// when main distinguished implicit constructors and fixed class scopes.
    pub fn has_main_v24(&self) -> bool {
        matches!(
            self.prefix,
            "bindings/" | "callbacks/" | "dynamic/" | "links/" | "retained/"
        )
    }

    /// Run the very same setup when recording and when executing imported code.
    ///
    /// # Panics
    ///
    /// A setup exception or failed precondition invalidates the fixture.
    pub fn execute(&self, program: &Program<Vec<u8>>) -> Realm<'static, Local> {
        let realm = Realm::new(&Local, &Policy::permissive());
        let expected = if self.options.goal == Goal::Module {
            Value::Undefined
        } else {
            Value::Boolean(true)
        };
        assert_eq!(
            run(realm.execute(program)).unwrap(),
            expected,
            "{}",
            self.prefix
        );
        if self.drain_before_save {
            while run(realm.run_next_job()).unwrap() {}
        }
        realm
    }
}

/// Use the identical writer for the append-only recorder and the same-version check.
///
/// # Panics
///
/// Every corpus entry must compile, execute and save successfully.
pub fn record(mut emit: impl FnMut(&str, &[u8])) {
    let policy = Policy::permissive();
    // Before the first execution there is no heap or embedded bytecode.
    let mut stream = Text::default();
    let empty = Realm::new(&Local, &policy).snapshot(&mut stream).unwrap();
    emit(
        &format!("empty-{SNAPSHOT_VERSION}.textproto"),
        &stream.encode(&empty),
    );

    for case in CASES {
        let program = run(compile(&Local, case.source, case.options, &policy)).unwrap();
        let mut budget = Budget::new(&policy);
        budget
            .spend(&Local, Resource::MemoryBytes, program.byte_len())
            .unwrap();
        let mut stream = Text::default();
        let mut encoder = Encoder::new(&Local, &mut stream, &budget, 1).unwrap();
        program.write_snapshot(&mut encoder).unwrap();
        let checkpoint = encoder.finish().unwrap();
        let suffix = if BYTECODE_VERSION == 24 && case.has_main_v24() {
            "-main"
        } else {
            ""
        };
        let name = format!(
            "{}bytecode-{BYTECODE_VERSION}{suffix}.textproto",
            case.prefix
        );
        emit(&name, &stream.encode(&checkpoint));

        let realm = case.execute(&program);
        let mut stream = Text::default();
        let checkpoint = realm.snapshot(&mut stream).unwrap();
        let name = format!(
            "{}realm-{SNAPSHOT_VERSION}-{BYTECODE_VERSION}.textproto",
            case.prefix
        );
        emit(&name, &stream.encode(&checkpoint));
    }
    for case in HOST_CASES {
        let (checkpoint, stream) = (case.record)();
        let name = format!(
            "{}/realm-{SNAPSHOT_VERSION}-{BYTECODE_VERSION}.textproto",
            case.name
        );
        emit(&name, &stream.encode(&checkpoint));
    }
}

/// Return the trusted extent and resource ledger separately from the encoded atoms.
///
/// # Panics
///
/// Panics on missing or unknown metadata. Only use with checked-in test fixtures.
pub fn fixture(bytes: &[u8]) -> (StoredCheckpoint, &[u8]) {
    let (fields, body) = jillclimb_fixture_text::split(bytes);
    let mut header = fields
        .lines()
        .map(|line| line.trim().split_once(": ").unwrap());
    let ("logical_bytes", extent) = header.next().unwrap() else {
        panic!("missing extent")
    };
    let mut budget = Budget::new(&Policy::permissive());
    for (name, count) in header {
        let resource = Resource::ALL
            .iter()
            .find(|r| r.name() == name)
            .unwrap_or_else(|| panic!("unknown resource: {name}"));
        budget
            .spend(&Local, *resource, count.parse().unwrap())
            .unwrap();
    }
    let checkpoint =
        Checkpoint::from_trusted_parts(&Local, &budget, extent.parse().unwrap()).unwrap();
    (checkpoint, body)
}

/// Keep a function reachable only through a host handle, with a mixture
/// of live and transferred references in a partly occupied root table.
fn record_roots() -> (CapturedCheckpoint, Text) {
    let policy = Policy::permissive();
    let realm = Realm::new(&Local, &policy);
    let code = run(compile(
        &Local,
        include_str!("cases/owned_roots.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let method = run(realm.execute_owned_object(&code)).unwrap().unwrap();
    let result = run(realm.call_owned(method.as_value(), None, &[])).unwrap();
    assert_eq!(method.id(), HandleId::new(0));
    assert_eq!(realm.persist(result).unwrap().id(), HandleId::new(1));
    let number = realm.retain(ValueHandle::Number(42.0)).unwrap();
    assert_eq!(number.id(), HandleId::new(2));
    let temporary = realm.retain(ValueHandle::Null).unwrap();
    // Zero has no backing limbs. Leave a gap in the saved handle IDs.
    let zero = run(compile(
        &Local,
        include_str!("cases/zero_root.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let zero = run(realm.execute_owned(&zero)).unwrap();
    assert_eq!(zero.id(), HandleId::new(4));
    drop(temporary);
    for (id, value) in [
        (5, ValueHandle::Undefined),
        (6, ValueHandle::Null),
        (7, ValueHandle::Boolean(true)),
    ] {
        let root = realm.retain(value).unwrap();
        assert_eq!(realm.persist(root).unwrap().id(), HandleId::new(id));
    }
    for (id, source) in [
        (8, include_str!("cases/string_root.js")),
        (9, include_str!("cases/symbol_root.js")),
    ] {
        let code = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let root = run(realm.execute_owned(&code)).unwrap();
        assert_eq!(realm.persist(root).unwrap().id(), HandleId::new(id));
    }
    let mut output = Text::default();
    let checkpoint = realm.snapshot(&mut output).unwrap();
    (checkpoint, output)
}

/// Reclaim the saved identities, invoke the original closure and compare
/// its result to a `BigInt` in the compacted store.
fn restore_roots(checkpoint: &StoredCheckpoint, data: &[u8]) {
    use jillclimb::{Atom, SnapshotReader};
    let mut input = jillclimb_fixture_text::Input::new(data);
    let realm = run(Realm::restore(
        &Local,
        &Policy::permissive(),
        checkpoint,
        &mut input,
    ))
    .unwrap();
    let method = realm
        .restored_object(checkpoint.trusted_object(HandleId::new(0)))
        .unwrap();
    let claim = |index| realm.restored_value(checkpoint.trusted_object(HandleId::new(index)));
    // A numeric root cannot turn into a function or consume a reclaimable
    // transfer through a failed object selection.
    assert!(matches!(
        realm.restored_object(checkpoint.trusted_object(HandleId::new(2))),
        Err(jillclimb::ExecutionError::Fault(
            jillclimb::Fault::InvalidState
        ))
    ));
    let expected = claim(1).unwrap();
    let number = claim(2).unwrap();
    assert_eq!(number.get().unwrap(), Value::Number(42.0));
    assert!(matches!(
        claim(3),
        Err(jillclimb::ExecutionError::Fault(
            jillclimb::Fault::InvalidState
        ))
    ));
    let zero = claim(4).unwrap();
    assert_eq!(
        zero.get().unwrap(),
        Value::BigInt(jillclimb::BigIntId::ZERO)
    );
    // The v38 writer additionally retained each primitive across compaction.
    if matches!(
        jillclimb_fixture_text::Input::new(data).read().unwrap(),
        Some(Atom::U32(38..))
    ) {
        for (index, expected) in [
            (5, Value::Undefined),
            (6, Value::Null),
            (7, Value::Boolean(true)),
        ] {
            assert_eq!(claim(index).unwrap().get().unwrap(), expected);
        }
        let text = claim(8).unwrap();
        let ValueHandle::String(id) = realm.value_handle(&text).unwrap() else {
            panic!("expected a string")
        };
        assert_eq!(
            realm.with_string(id, String::from_utf16_lossy).unwrap(),
            "yzxyzxy"
        );
        let symbol = claim(9).unwrap();
        let code = run(compile(
            &Local,
            include_str!("cases/symbol_root.js"),
            CompileOptions::default(),
            &Policy::permissive(),
        ))
        .unwrap();
        assert_eq!(symbol, run(realm.execute_owned(&code)).unwrap());
    }
    let actual = run(realm.call_owned(method.as_value(), None, &[])).unwrap();
    assert_eq!(actual, expected);
    let ValueHandle::BigInt(id) = realm.value_handle(&actual).unwrap() else {
        panic!("expected a bigint")
    };
    realm
        .with_bigint(id, |negative, limbs| {
            assert!(!negative);
            assert_eq!(limbs, &[42]);
        })
        .unwrap();
}
