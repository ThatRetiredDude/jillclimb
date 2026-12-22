//! Load each writer's actual bytes through the public interpreter APIs.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::{HashSet, TryReserveError};
use std::convert::Infallible;
use std::fs;
use std::mem::{Discriminant, discriminant};
use std::path::Path;

use jillclimb::bytecode::{
    BYTECODE_VERSION, BytecodeError, Constant, ConstantId, Function, Instruction, Layout, Limbs,
    ModuleEntry, Program as Image, Register, Sections, Text,
};
use jillclimb::{
    Atom, Budget, CacheHeader, CacheReader, CacheRecord, Capability, Checkpoint, CompileOptions,
    Fault, Goal, Limit, Policy, Program, Realm, Resource, SNAPSHOT_VERSION, SnapshotError,
    SnapshotReader, SnapshotRecordError, StoredCheckpoint, Value, ValueHandle, compile,
    export_cache, import_cache,
};
use jillclimb_compatibility::{CASES, Case, HOST_CASES, fixture, record};
use jillclimb_fixture_text::Input;
use jillclimb_host::{Local, poll, run};
use jillclimb_records::{
    CONSTANT_BYTES, Encoding as _, FUNCTION_BYTES, INSTRUCTION_BYTES, MODULE_ENTRY_BYTES,
};
use jillclimb_snapshot::{Decoder, Encoder};
use jillclimb_snapshot_examples::{Encoding, Output};

const FIXTURES: &str = "tests/suites/compatibility/fixtures";
// Pin the original promises here, not to the reader's advertised minimum.
// Each release may advance either format or both. Never drop an earlier pair.
const REALMS: &[(u32, u32)] = &[
    (26, 22),
    (27, 22),
    (27, 23),
    (28, 23),
    (29, 23),
    (29, 24),
    (30, 24),
    (32, 24),
    (33, 24),
    (34, 24),
    (35, 24),
    (35, 25),
    (36, 25),
    (37, 25),
    (38, 25),
];

// Mutate logical fields, not byte offsets in a particular host encoding.
struct Fields<'a>(std::slice::Iter<'a, Atom>);

impl SnapshotReader for Fields<'_> {
    type Error = Infallible;

    fn read(&mut self) -> Result<Option<Atom>, Self::Error> {
        Ok(self.0.next().copied())
    }
}

// The cache API accepts typed records, not a versioned byte stream. Decode
// the frozen writer's fields directly: export_cache on a restored Program
// would only ever exercise the *current* version of the cache importer.
struct FrozenCache<'a>(std::vec::IntoIter<CacheRecord<'a>>);

impl CacheReader for FrozenCache<'_> {
    type Error = Infallible;

    fn next_record(&mut self) -> Result<Option<CacheRecord<'_>>, Self::Error> {
        Ok(self.0.next())
    }
}

fn load(name: &str) -> Vec<u8> {
    eprintln!("Loading {name}");
    fs::read(Path::new(FIXTURES).join(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn fields(name: &str) -> (StoredCheckpoint, Vec<Atom>) {
    let bytes = load(name);
    let (checkpoint, data) = fixture(&bytes);
    let mut input = Input::new(data);
    let mut atoms = Vec::new();
    while let Some(atom) = input.read().unwrap() {
        atoms.push(atom);
    }
    (checkpoint, atoms)
}

/// Reading old bytes alone cannot catch a writer silently changing the current
/// format. Pin the actual output, including each program's verification charge.
#[test]
fn current_writer() {
    record(|name, bytes| {
        let saved = load(name);
        // The imports setup parks a rejected promise. Its new own message
        // adds a string and a property, not a wire format change. Pin both
        // streams and every changed field against the original fixture.
        let saved = if name == "imports/realm-38-25.textproto" {
            jillclimb_fixture_text::verify(&saved);
            jillclimb_fixture_text::verify(bytes);
            let mut expected = String::from_utf8(saved).unwrap();
            for (old, new) in [
                (
                    "  logical_bytes: 102721\n  fuel: 9353\n",
                    "  logical_bytes: 102810\n  fuel: 9515\n",
                ),
                (
                    "bcd4b41f3469940b6cfa0fcf9ad010e6c0950be1ef3a69ea87fdf76d557be9c0",
                    "2cdc27590bf99bd817700be30f5cf5e6d4f8b60cbfb6ce6e5c56b3608ee8467e",
                ),
                (
                    "    slot_count: 5040\n    utf16_count: 7308\n",
                    "    slot_count: 5042\n    utf16_count: 7340\n",
                ),
                (
                    "    slot { id: 5039 kind: SLOT_OBJECT object { extensible: true \
                     prototype { present: true id: 240 } kind: OBJECT_ERROR } }\n",
                    concat!(
                        r#"    slot { id: 5039 kind: SLOT_STRING string_end: 7340 "#,
                        r#"text: "loader rejected module \"missing\"" }"#,
                        "\n    slot { id: 5040 kind: SLOT_OBJECT object { extensible: true ",
                        "prototype { present: true id: 240 } kind: OBJECT_ERROR } }\n",
                        "    slot { id: 5041 kind: SLOT_PROPERTY property { owner_id: 5040 ",
                        "key { tag: STRING string_id: 196 } has_descriptor: true ",
                        "configurable: true enumerable: false descriptor_kind: DESCRIPTOR_DATA ",
                        "writable: true value { tag: STRING string_id: 5039 } } }\n",
                    ),
                ),
                ("        object_id: 5039\n", "        object_id: 5040\n"),
            ] {
                assert_eq!(expected.matches(old).count(), 1, "{old}");
                expected = expected.replacen(old, new, 1);
            }
            let (checkpoint, data) = fixture(bytes);
            let imports = HOST_CASES
                .iter()
                .find(|case| case.name == "imports")
                .unwrap();
            (imports.restore)(&checkpoint, data);
            expected.into_bytes()
        } else {
            saved
        };
        // Splitting crowded intern buckets changes the setup's execution
        // cost. Restore still preserves the original charge. Pin both
        // totals, the complete realm body and every other header field.
        let fuel = match name {
            "collisions/realm-38-25.textproto" => Some((181_450, 56_234)),
            "ranked/realm-38-25.textproto" => Some((18_362_915, 1_031_331)),
            _ => None,
        };
        if let Some((original, indexed)) = fuel {
            let (before, body) = jillclimb_fixture_text::split(&saved);
            let (after, actual) = jillclimb_fixture_text::split(bytes);
            let original = format!("  fuel: {original}\n");
            let indexed = format!("  fuel: {indexed}\n");
            assert_eq!(before.matches(&original).count(), 1);
            assert_eq!(after, before.replacen(&original, &indexed, 1));
            assert!(actual == body, "{name} changed its logical stream");
            jillclimb_fixture_text::verify(bytes);
            return;
        }
        if saved != bytes {
            let expected = str::from_utf8(&saved).unwrap();
            let actual = str::from_utf8(bytes).unwrap();
            let line = expected
                .lines()
                .zip(actual.lines())
                .position(|(a, b)| a != b)
                .unwrap_or_else(|| expected.lines().count().min(actual.lines().count()));
            panic!(
                "{name} line {}: expected {:?}, got {:?}; bump the version and migrate for wire changes, don't replace fixtures",
                line + 1,
                expected.lines().nth(line),
                actual.lines().nth(line)
            );
        }
    });
}

/// Pin the pre-migration checkpoint, widths and values even if a later codec
/// changes the meaning of an opcode, enum symbol or compressed string.
#[test]
fn frozen_fields() {
    let mut dirs = vec![Path::new(FIXTURES).to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == "textproto") {
                eprintln!("Checking {}", path.display());
                jillclimb_fixture_text::verify(&fs::read(path).unwrap());
            }
        }
    }
}

/// Every current instruction must occur in a saved input, not just a probe.
#[test]
fn packed_programs() {
    check_programs(BYTECODE_VERSION, Instruction::VARIANT_COUNT);
}

/// Exercise each older writer independently, without recompiling the source.
#[test]
fn migrate_programs() {
    for version in 18..BYTECODE_VERSION {
        // v22 introduced RequireCoercible and PatternNext. Don't pool
        // versions or count instructions emitted by a migration or probe.
        let expected = match version {
            18..=21 => 89,
            22..=24 => 91,
            _ => panic!("pin the previous writer's instruction inventory"),
        };
        check_programs(version, expected);
    }
}

fn program_files(case: &Case, version: u32) -> impl Iterator<Item = String> {
    let prefix = case.prefix;
    // The two v23 writers produced byte-identical files except for
    // these verification charges. Exercise both where they differed.
    let indexed = version == 23
        && matches!(
            prefix,
            "" | "capture_cost/"
                | "indexed_names/"
                | "module/"
                | "module_rows/"
                | "patterns/"
                | "strict/"
        );
    let alternate = indexed || (version == 24 && case.has_main_v24());
    std::iter::once(format!("{prefix}bytecode-{version}.textproto"))
        .chain(alternate.then(|| format!("{prefix}bytecode-{version}-main.textproto")))
}

fn check_programs(version: u32, expected: usize) {
    let mut stored = HashSet::new();
    for case in CASES {
        if version >= case.first.1 {
            for name in program_files(case, version) {
                check_program(case, version, &name, &mut stored);
            }
        }
    }
    assert_eq!(stored.len(), expected, "missing instruction in v{version}");
}

fn check_program(
    case: &Case,
    version: u32,
    name: &str,
    stored: &mut HashSet<Discriminant<Instruction>>,
) {
    let policy = Policy::permissive();
    let bytes = load(name);
    let (checkpoint, data) = fixture(&bytes);
    let imported = import_frozen_cache(
        case.source,
        case.options,
        version,
        &checkpoint,
        data,
        stored,
    )
    .unwrap();

    let mut input = Input::new(data);
    let (mut decoder, mut budget) =
        Decoder::new(&Local, &mut input, &checkpoint, &policy, 1).unwrap();
    let restored = run(Image::read_snapshot(&Local, &mut budget, &mut decoder)).unwrap();
    decoder.finish().unwrap();
    let program = &restored.keep().into_top_level().unwrap();
    assert_eq!(program.source(), Some(case.source));
    assert_eq!(program.options(), case.options);

    let mut out = Output::new(Encoding::Fixed);
    let mut encoder = Encoder::new(&Local, &mut out, &budget, 1).unwrap();
    program.write_snapshot(&mut encoder).unwrap();
    let current = encoder.finish().unwrap();
    let mut header = out.input();
    assert_eq!(header.read().unwrap(), Some(Atom::U32(1)));
    assert_eq!(header.read().unwrap(), Some(Atom::U32(BYTECODE_VERSION)));

    let mut input = out.input();
    let (mut decoder, mut budget) = Decoder::new(&Local, &mut input, &current, &policy, 1).unwrap();
    let again = run(Image::read_snapshot(&Local, &mut budget, &mut decoder)).unwrap();
    decoder.finish().unwrap();
    let again = again.keep().into_top_level().unwrap();
    // The typed cache exports current records from an upgraded image.
    // Import them without compiling source or relying on the packed codec.
    let cached = run(import_cache(
        &Local,
        case.source,
        case.options,
        &policy,
        &mut export_cache(program),
    ))
    .unwrap();
    for other in [&imported, &again, &cached] {
        assert_eq!(other.verify_work(), program.verify_work());
        assert!(
            program
                .borrowed()
                .unwrap()
                .identical(
                    &Local,
                    &mut Budget::new(&policy),
                    &other.borrowed().unwrap()
                )
                .unwrap()
        );
    }
    for code in [program, &imported, &again, &cached] {
        let realm = case.execute(code);
        resume(case, &realm);
    }
}

// The v18–v25 standalone files store the same record sections as the typed
// cache, preceded by a frame and a verification cost specific to snapshots.
fn import_frozen_cache(
    source_text: &str,
    options: CompileOptions,
    version: u32,
    checkpoint: &Checkpoint,
    data: &[u8],
    stored: &mut HashSet<Discriminant<Instruction>>,
) -> Result<Program<Vec<u8>>, jillclimb::CacheError<TryReserveError, Infallible>> {
    let policy = Policy::permissive();
    let mut input = Input::new(data);
    let (mut decoder, _) = Decoder::new(&Local, &mut input, checkpoint, &policy, 1).unwrap();
    let header = CacheHeader {
        version: decoder.u32().unwrap(),
        options: CompileOptions {
            goal: match decoder.u8().unwrap() {
                0 => Goal::Script,
                1 => Goal::Module,
                other => panic!("unexpected standalone source format: {other}"),
            },
            strict: decoder.flag().unwrap(),
        },
        source_bytes: decoder.size().unwrap(),
        layout: Layout {
            registers: decoder.u32().unwrap(),
            constants: decoder.u32().unwrap(),
            instructions: decoder.u32().unwrap(),
        },
        sections: Sections {
            text_units: decoder.u32().unwrap(),
            functions: decoder.u32().unwrap(),
            module_entries: decoder.u32().unwrap(),
        },
    };
    assert_eq!(header.version, version);
    let _work = decoder.size().unwrap();
    let mut records = vec![CacheRecord::Header(header)];
    let source: Vec<_> = (0..header.source_bytes)
        .map(|_| decoder.u8().unwrap())
        .collect();
    if !source.is_empty() {
        records.push(CacheRecord::Source(&source));
    }
    for _ in 0..header.sections.text_units {
        records.push(CacheRecord::Unit(u16::from_le_bytes([
            decoder.u8().unwrap(),
            decoder.u8().unwrap(),
        ])));
    }
    for _ in 0..header.layout.constants {
        let slot: [u8; CONSTANT_BYTES] = std::array::from_fn(|_| decoder.u8().unwrap());
        records.push(CacheRecord::Constant(Constant::decode(&slot).unwrap()));
    }
    for _ in 0..header.sections.functions {
        let slot: [u8; FUNCTION_BYTES] = std::array::from_fn(|_| decoder.u8().unwrap());
        records.push(CacheRecord::Function(Function::decode(&slot).unwrap()));
    }
    for _ in 0..header.sections.module_entries {
        let slot: [u8; MODULE_ENTRY_BYTES] = std::array::from_fn(|_| decoder.u8().unwrap());
        records.push(CacheRecord::ModuleEntry(
            ModuleEntry::decode(&slot).unwrap(),
        ));
    }
    for _ in 0..header.layout.instructions {
        let slot: [u8; INSTRUCTION_BYTES] = std::array::from_fn(|_| decoder.u8().unwrap());
        let instruction = Instruction::decode(&slot).unwrap();
        stored.insert(discriminant(&instruction));
        records.push(CacheRecord::Instruction(instruction));
    }
    decoder.finish().unwrap();
    run(import_cache(
        &Local,
        source_text,
        options,
        &policy,
        &mut FrozenCache(records.into_iter()),
    ))
}

/// Writers af4501c3 (bytecode 24) and c7ce8929 (25) installed hostGlobal,
/// created two buffers with Reflect.construct, retained one with Reflect.set and
/// queued a reaction with Promise.resolve and Promise.prototype.then.
/// With no embedded program the reader needs a trusted writer identity to
/// select the reaction field and the original allocation sizes. A single
/// buffer would exactly offset the job slot size difference.
fn restore_programless_v35(mut check: impl FnMut(&Realm<'_, Local>)) {
    let owned = load("programless/realm-35-24.textproto");
    let disposal = load("programless/realm-35-25.textproto");
    let (header, owned_data) = fixture(&owned);
    let (disposal, disposal_data) = fixture(&disposal);
    let owned = StoredCheckpoint::from_owned_v35(&Local, header.budget(), header.bytes()).unwrap();
    let memory = owned.budget().used(Resource::MemoryBytes);
    assert_ne!(memory, disposal.budget().used(Resource::MemoryBytes));
    // The two owned buffer slots now also store serials across compaction.
    let memory = memory + 2 * size_of::<u64>();
    let policy = Policy::permissive();
    for (checkpoint, data, version) in [(owned, owned_data, 24), (disposal, disposal_data, 25)] {
        let mut prefix = Input::new(data);
        assert_eq!(prefix.read().unwrap(), Some(Atom::U32(35)));
        assert_eq!(prefix.read().unwrap(), Some(Atom::U8(0)));
        assert_eq!(prefix.read().unwrap(), Some(Atom::U32(0)));
        // Positional codecs omit structure callbacks. Read exactly the same
        // historical atoms through both interfaces, without saving first.
        let (_, atoms) = fields(&format!("programless/realm-35-{version}.textproto"));
        let named = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut Input::new(data),
        ))
        .unwrap();
        let positional = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut Fields(atoms.iter()),
        ))
        .unwrap();
        for realm in [named, positional] {
            assert_eq!(realm.used(Resource::MemoryBytes).unwrap(), memory);
            assert_eq!(
                realm.used(Resource::Fuel).unwrap(),
                checkpoint.budget().used(Resource::Fuel)
            );
            assert_eq!(realm.used(Resource::Jobs).unwrap(), 1);
            check(&realm);
        }
    }
}

/// A new capture keeps the same buffer and exactly one runnable reaction.
#[test]
fn programless_buffer() {
    let policy = Policy::permissive();
    let check = run(compile(
        &Local,
        include_str!("cases/programless_buffer.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    restore_programless_v35(|realm| {
        let mut out = Output::new(Encoding::Fixed);
        let current = realm.snapshot(&mut out).unwrap();
        let copy = run(Realm::restore(&Local, &policy, &current, &mut out.input())).unwrap();
        for target in [realm, &copy] {
            assert!(run(target.run_next_job()).unwrap());
            assert!(!run(target.run_next_job()).unwrap());
            assert_eq!(
                run(target.execute_value(&check)).unwrap(),
                ValueHandle::Boolean(true)
            );
        }
    });
}

/// An attested layout cannot override the stream version or a program header.
#[test]
fn damaged_v35_writer() {
    let policy = Policy::permissive();
    for name in ["module/realm-35-25.textproto", "empty-34.textproto"] {
        let bytes = load(name);
        let (header, data) = fixture(&bytes);
        let owned =
            StoredCheckpoint::from_owned_v35(&Local, header.budget(), header.bytes()).unwrap();
        assert!(matches!(
            run(Realm::restore(
                &Local,
                &policy,
                &owned,
                &mut Input::new(data)
            )),
            Err(SnapshotError::Version)
        ));
    }
    let bytes = load("bytecode-24.textproto");
    let (header, data) = fixture(&bytes);
    let owned = StoredCheckpoint::from_owned_v35(&Local, header.budget(), header.bytes()).unwrap();
    assert!(matches!(
        Decoder::new(&Local, &mut Input::new(data), &owned, &policy, 1),
        Err(SnapshotError::Version)
    ));
}

/// The v36 writers share a bytecode version. Selecting the wrong layout
/// must reject the absent or unexpected host root section even when empty.
#[test]
fn damaged_v36_writer() {
    let policy = Policy::permissive();
    for name in [
        "empty-35.textproto",
        "empty-36.textproto",
        "empty-37.textproto",
    ] {
        let bytes = load(name);
        let (header, data) = fixture(&bytes);
        let owned =
            StoredCheckpoint::from_owned_v36(&Local, header.budget(), header.bytes()).unwrap();
        assert!(
            run(Realm::restore(
                &Local,
                &policy,
                &owned,
                &mut Input::new(data)
            ))
            .is_err()
        );
    }
    let (header, mut atoms) = fields("dynamic/realm-36-25-owned.textproto");
    let owned = StoredCheckpoint::from_owned_v36(&Local, header.budget(), header.bytes()).unwrap();
    assert_eq!(atoms[5], Atom::U32(25));
    atoms[5] = Atom::U32(24);
    assert!(matches!(
        run(Realm::restore(
            &Local,
            &policy,
            &owned,
            &mut Fields(atoms.iter())
        )),
        Err(SnapshotError::Version)
    ));
    let bytes = load("empty-36-owned.textproto");
    let (unmarked, data) = fixture(&bytes);
    assert!(
        run(Realm::restore(
            &Local,
            &policy,
            &unmarked,
            &mut Input::new(data)
        ))
        .is_err()
    );
}

/// The storage preview shared v37 with keyed services but never saved
/// authority to install one. No resolver may see a mislabeled grant.
#[test]
fn damaged_v37_writer() {
    let (header, mut atoms) = fields("dynamic/realm-37-25-owned.textproto");
    let owned = StoredCheckpoint::from_owned_v37(&Local, header.budget(), header.bytes()).unwrap();
    assert_eq!(atoms[5], Atom::U32(25));
    atoms[5] = Atom::U32(24);
    assert!(matches!(
        run(Realm::restore(
            &Local,
            &Policy::permissive(),
            &owned,
            &mut Fields(atoms.iter())
        )),
        Err(SnapshotError::Version)
    ));
    for name in [
        "empty-36.textproto",
        "empty-38.textproto",
        "function_key/realm-37-25.textproto",
        "host_methods/realm-37-25.textproto",
    ] {
        let bytes = load(name);
        let (header, data) = fixture(&bytes);
        let preview =
            StoredCheckpoint::from_owned_v37(&Local, header.budget(), header.bytes()).unwrap();
        assert!(
            run(Realm::restore_with_functions(
                &Local,
                &Policy::permissive(),
                &preview,
                &mut Input::new(data),
                |_| panic!("storage preview requested a grant"),
            ))
            .is_err()
        );
    }
}

/// Identical guest atoms can require different live storage charges.
/// Refuse a swapped writer before resolving any host grants.
#[test]
fn damaged_v37_storage_charge() {
    let (unmarked, owned_atoms) = fields("realm-37-25-owned.textproto");
    let (header, main_atoms) = fields("realm-37-25.textproto");
    assert_eq!(owned_atoms, main_atoms);
    assert_ne!(
        unmarked.budget().used(Resource::MemoryBytes),
        header.budget().used(Resource::MemoryBytes)
    );
    let marked = StoredCheckpoint::from_owned_v37(&Local, header.budget(), header.bytes()).unwrap();
    for (checkpoint, atoms) in [(unmarked, owned_atoms), (marked, main_atoms)] {
        assert!(matches!(
            run(Realm::restore_with_functions(
                &Local,
                &Policy::permissive(),
                &checkpoint,
                &mut Fields(atoms.iter()),
                |_| panic!("inconsistent storage charges requested a grant"),
            )),
            Err(SnapshotError::Record(SnapshotRecordError::Usage(
                Resource::MemoryBytes
            )))
        ));
    }
}

/// A positional codec cannot detect the changed reaction field name. Even
/// there, swapped writer identities must fail live storage reconciliation.
#[test]
fn damaged_programless_layout() {
    let policy = Policy::permissive();
    let (unmarked, owned_atoms) = fields("programless/realm-35-24.textproto");
    let (header, disposal_atoms) = fields("programless/realm-35-25.textproto");
    assert_eq!(owned_atoms, disposal_atoms);
    let marked = StoredCheckpoint::from_owned_v35(&Local, header.budget(), header.bytes()).unwrap();
    for (checkpoint, atoms) in [(unmarked, owned_atoms), (marked, disposal_atoms)] {
        let mut input = Fields(atoms.iter());
        assert!(matches!(
            run(Realm::restore(&Local, &policy, &checkpoint, &mut input)),
            Err(SnapshotError::Record(SnapshotRecordError::Usage(
                Resource::MemoryBytes
            )))
        ));
    }
}

/// Isolate successful reads: no compiler, guest execution, saving, rejected
/// snapshots or re-import of already upgraded images can contribute coverage.
#[test]
fn restore_only() {
    for writer in [36, 37] {
        owned_writer(writer, true);
    }
    restore_programless_v35(|_| {});
    // Exercise the private adapter upgrade on actual writer output. Do
    // not grant a service, run guest code or save here.
    for pair in [
        jillclimb_paired_realms::PAIR_8,
        jillclimb_paired_realms::PAIR_9,
        jillclimb_paired_realms::PAIR_10,
        jillclimb_paired_realms::RESAVED_9,
    ] {
        let (saved, mut input) = pair.open();
        let realm = run(Realm::restore(
            &Local,
            &Policy::permissive(),
            &saved,
            &mut input,
        ))
        .unwrap();
        assert_eq!(realm.used(Resource::Fuel).unwrap(), pair.fuel);
    }
    for version in 18..=BYTECODE_VERSION {
        let mut stored = HashSet::new();
        for case in CASES {
            if version >= case.first.1 {
                for name in program_files(case, version) {
                    let bytes = load(&name);
                    let (checkpoint, data) = fixture(&bytes);
                    let imported = import_frozen_cache(
                        case.source,
                        case.options,
                        version,
                        &checkpoint,
                        data,
                        &mut stored,
                    )
                    .unwrap();
                    let packed = read_packed(&checkpoint, data);
                    assert_eq!(imported.verify_work(), packed.verify_work());
                    assert_eq!(packed.source(), Some(case.source));
                }
            }
        }
    }
    for name in [
        "regexp-22.textproto",
        "module-23.textproto",
        "class-after-yield-23.textproto",
    ] {
        let bytes = load(name);
        let (checkpoint, data) = fixture(&bytes);
        read_packed(&checkpoint, data);
    }

    for version in (29..=SNAPSHOT_VERSION).filter(|&v| v != 31) {
        let bytes = load(&format!("empty-{version}.textproto"));
        let (checkpoint, data) = fixture(&bytes);
        jillclimb_shared::restore_only("", &checkpoint, data);
    }
    for &(snapshot, bytecode) in REALMS {
        for case in CASES {
            if has_realm(case, snapshot, bytecode) {
                let bytes = load(&format!(
                    "{}realm-{snapshot}-{bytecode}.textproto",
                    case.prefix
                ));
                let (checkpoint, data) = fixture(&bytes);
                jillclimb_shared::restore_only("", &checkpoint, data);
            }
        }
        for case in HOST_CASES {
            if snapshot >= case.first.0 && bytecode >= case.first.1 {
                let bytes = load(&format!(
                    "{}/realm-{snapshot}-{bytecode}.textproto",
                    case.name
                ));
                let (checkpoint, data) = fixture(&bytes);
                jillclimb_shared::restore_only(case.name, &checkpoint, data);
            }
        }
    }
}

fn read_packed(checkpoint: &Checkpoint, data: &[u8]) -> Program<Vec<u8>> {
    let mut input = Input::new(data);
    let (mut decoder, mut budget) =
        Decoder::new(&Local, &mut input, checkpoint, &Policy::permissive(), 1).unwrap();
    let program = run(Image::read_snapshot(&Local, &mut budget, &mut decoder)).unwrap();
    decoder.finish().unwrap();
    program.keep().into_top_level().unwrap()
}

/// The pre-index v23 writer scoped attributes to one request and skipped
/// string comparisons for repeated IDs. The last two var x rows share an
/// ID via the typed cache; the first has a separate, equal string.
#[test]
fn historical_module_work() {
    let bytes = load("module-23.textproto");
    let (checkpoint, data) = fixture(&bytes);
    let program = read_packed(&checkpoint, data);
    let row = |index| {
        program
            .module_entry(jillclimb::bytecode::ModuleEntryId(index))
            .unwrap()
    };
    assert_ne!(row(1), row(2));
    assert_eq!(row(2), row(3));
    let cached = run(import_cache(
        &Local,
        program.source().unwrap(),
        program.options(),
        &Policy::permissive(),
        &mut export_cache(&program),
    ))
    .unwrap();
    assert_eq!(program.verify_work(), cached.verify_work());
}

/// Two v22 writers charged different work for three occurrences of one
/// capture name. A real early image must pass verification and execute.
#[test]
fn historical_regexp_work() {
    let bytes = load("regexp-22.textproto");
    let (checkpoint, data) = fixture(&bytes);
    let program = read_packed(&checkpoint, data);
    let realm = Realm::new(&Local, &Policy::permissive());
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// The first three realm writers stored Intl mode only in a materialized heap.
/// Neither original mode can be recovered from an empty realm.
#[test]
fn legacy_empty_realm_needs_locale_mode() {
    for version in 26..=28 {
        let bytes = load(&format!("empty-{version}.textproto"));
        let (checkpoint, data) = fixture(&bytes);
        let result = run(Realm::restore(
            &Local,
            &Policy::permissive(),
            &checkpoint,
            &mut Input::new(data),
        ));
        assert!(matches!(
            result,
            Err(SnapshotError::Record(
                SnapshotRecordError::MissingLocaleMode
            ))
        ));
    }
}

/// In this c3a515696 generator, no yield can suspend class evaluation.
/// Empty and nonempty explicit constructors keep their body environments.
#[test]
fn legacy_private_class_after_yield() {
    let bytes = load("class-after-yield-23.textproto");
    let (checkpoint, data) = fixture(&bytes);
    let packed = read_packed(&checkpoint, data);
    let cache = import_frozen_cache(
        packed.source().unwrap(),
        packed.options(),
        23,
        &checkpoint,
        data,
        &mut HashSet::new(),
    )
    .unwrap();
    let policy = Policy::permissive();
    let probe = run(compile(
        &Local,
        include_str!("cases/class_after_yield.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for program in [&packed, &cache] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(program)).unwrap();
        assert_eq!(run(realm.execute(&probe)).unwrap(), Value::Boolean(true));
    }
}

/// Both v24 writers use the same version. Only the synthetic constructor
/// should take the default-base path for a proxy's prototype lookup.
#[test]
fn legacy_constructor_identity() {
    let before = load("links/bytecode-24.textproto");
    let after = load("links/bytecode-24-main.textproto");
    let (checkpoint, data) = fixture(&after);
    let expected = read_packed(&checkpoint, data);
    let (checkpoint, data) = fixture(&before);
    let program = read_packed(&checkpoint, data);
    let cache = import_frozen_cache(
        expected.source().unwrap(),
        expected.options(),
        24,
        &checkpoint,
        data,
        &mut HashSet::new(),
    )
    .unwrap();
    for i in 0..program.sections().functions {
        let id = jillclimb::bytecode::FunctionId(i);
        assert_eq!(program.function(id), expected.function(id));
        assert_eq!(cache.function(id), expected.function(id));
    }
}

/// A generator compiled by c3a515696 returned its shadowed private argument
/// during cleanup. Re-export by ace81742b as v24 preserved the bad unwind.
#[test]
fn legacy_generator_cannot_resume_in_private_scope() {
    let source = include_str!("cases/private_generator.raw.js");
    let options = CompileOptions::default();
    let policy = Policy::permissive();
    for version in [23, 24] {
        let bytes = load(&format!("private-generator-{version}.textproto"));
        let (checkpoint, data) = fixture(&bytes);
        let imported = import_frozen_cache(
            source,
            options,
            version,
            &checkpoint,
            data,
            &mut HashSet::new(),
        );
        let mut input = Input::new(data);
        let (mut decoder, mut budget) =
            Decoder::new(&Local, &mut input, &checkpoint, &policy, 1).unwrap();
        let packed = run(Image::read_snapshot(&Local, &mut budget, &mut decoder));
        assert!(matches!(
            imported,
            Err(jillclimb::CacheError::Fault(Fault::Bytecode(
                BytecodeError::LegacyClassScope
            )))
        ));
        assert!(matches!(
            packed,
            Err(SnapshotError::Fault(Fault::Bytecode(
                BytecodeError::LegacyClassScope
            )))
        ));
    }
    let program = run(compile(&Local, source, options, &policy)).unwrap();
    let imported = run(import_cache(
        &Local,
        source,
        options,
        &policy,
        &mut export_cache(&program),
    ))
    .unwrap();
    let realm = Realm::new(&Local, &policy);
    run(realm.execute(&imported)).unwrap();
    let suspend = run(compile(
        &Local,
        include_str!("cases/private_generator_suspend.js"),
        options,
        &policy,
    ))
    .unwrap();
    assert_eq!(run(realm.execute(&suspend)).unwrap(), Value::Boolean(true));
    let mut out = Output::new(Encoding::Fixed);
    let cp = realm.snapshot(&mut out).unwrap();
    let copy = run(Realm::restore(&Local, &policy, &cp, &mut out.input())).unwrap();
    let probe = run(compile(
        &Local,
        include_str!("cases/private_generator_resume.js"),
        options,
        &policy,
    ))
    .unwrap();
    assert_eq!(run(copy.execute(&probe)).unwrap(), Value::Number(0.0));
}

/// A byte-aligned host image must pay the writer's actual slot price.
/// The v37 stream is identical to Local's. Only the host ledger differs.
#[test]
fn inline_program_storage() {
    const IMAGE_BYTES: usize = 633;
    const V37_SLOT: usize = 784;
    const V37_MEMORY: usize = 462_749;

    struct Inline;

    impl jillclimb::Host for Inline {
        type Error = TryReserveError;

        fn cancelled(&self) -> bool {
            false
        }
    }

    impl jillclimb::ExtensionHost for Inline {}

    macro_rules! storage {
        (BytecodeBuffer, bytecode_buffer, u8) => {
            type BytecodeBuffer = [u8; IMAGE_BYTES];

            async fn bytecode_buffer(
                &self,
                count: usize,
            ) -> Result<Self::BytecodeBuffer, Self::Error> {
                assert_eq!(count, IMAGE_BYTES);
                Ok([0; IMAGE_BYTES])
            }
        };
        ($buffer:ident, $request:ident, $element:ty) => {
            jillclimb_host::implement_storage!($buffer, $request, $element);
        };
    }
    jillclimb_host::implement_storage!(Inline => storage);

    let bytes = load("unit_argument/realm-37-25.textproto");
    let (saved, data) = fixture(&bytes);
    let policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    // Recorded with 40eff11b and this inline provider.
    for &resource in Resource::ALL {
        let used = if resource == Resource::MemoryBytes {
            V37_MEMORY
        } else {
            saved.budget().used(resource)
        };
        budget.spend(&Inline, resource, used).unwrap();
    }
    let saved = Checkpoint::from_trusted_parts(&Inline, &budget, saved.bytes()).unwrap();
    let realm = run(Realm::restore(
        &Inline,
        &policy,
        &saved,
        &mut Input::new(data),
    ))
    .unwrap();
    let mut out = Output::new(Encoding::Fixed);
    let current = realm.snapshot(&mut out).unwrap();
    let copy = run(Realm::restore(&Inline, &policy, &current, &mut out.input())).unwrap();
    let case = CASES
        .iter()
        .find(|case| case.prefix == "unit_argument/")
        .unwrap();
    let probe = run(compile(&Local, case.probes[0], case.options, &policy)).unwrap();
    for target in [&realm, &copy] {
        assert_eq!(
            target.used(Resource::Fuel).unwrap(),
            budget.used(Resource::Fuel)
        );
        assert_eq!(
            target.used(Resource::MemoryBytes).unwrap(),
            V37_MEMORY - V37_SLOT + size_of::<jillclimb::ProgramSlot<[u8; IMAGE_BYTES]>>()
        );
        assert_eq!(run(target.execute(&probe)).unwrap(), Value::Boolean(true));
    }
}

/// A v34 writer can carry a bridge bootstrap from before adapter origins
/// existed. The isolated program registries were written with ace81742b.
#[test]
fn legacy_bridge_needs_adapter_origin() {
    use jillclimb_programs::{CodeId, Programs};
    for (name, adapter) in [
        ("bridge-adapter-34.textproto", true),
        ("bridge-source-34.textproto", false),
    ] {
        let bytes = load(name);
        let (checkpoint, data) = fixture(&bytes);
        let mut input = Input::new(data);
        let (mut decoder, mut budget) =
            Decoder::realm(&Local, &mut input, &checkpoint, &Policy::permissive()).unwrap();
        let loaded = run(Programs::read_snapshot(&Local, &mut budget, &mut decoder));
        if adapter {
            let programs = loaded.unwrap();
            assert!(programs.is_adapter(CodeId(0)).unwrap());
            decoder.finish().unwrap();
        } else {
            assert!(matches!(
                loaded,
                Err(SnapshotError::Record(
                    SnapshotRecordError::MissingAdapterOrigin
                ))
            ));
        }
    }
}

/// A realm saved before its first script must still bootstrap on demand.
fn check_empty(version: u32) {
    let bytes = load(&format!("empty-{version}.textproto"));
    let (checkpoint, data) = fixture(&bytes);
    resume_empty(version, &checkpoint, data);
}

fn resume_empty(version: u32, checkpoint: &Checkpoint, data: &[u8]) {
    let policy = Policy::permissive();
    let probe = run(compile(
        &Local,
        include_str!("cases/empty_realm.js"),
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();

    let input = || Input::new(data);
    assert_eq!(input().read().unwrap(), Some(Atom::U32(version)));
    let realm = run(Realm::restore(&Local, &policy, checkpoint, &mut input())).unwrap();
    assert_eq!(realm.used(Resource::Fuel).unwrap(), 0);
    let mut out = Output::new(Encoding::Fixed);
    let current = realm.snapshot(&mut out).unwrap();
    assert_eq!(
        out.input().read().unwrap(),
        Some(Atom::U32(SNAPSHOT_VERSION))
    );
    let copy = run(Realm::restore(&Local, &policy, &current, &mut out.input())).unwrap();
    for target in [&realm, &copy] {
        assert_eq!(run(target.execute(&probe)).unwrap(), Value::Number(42.0));
    }
}

/// Legacy slot authority expires at compaction even if the slot still
/// holds an object. Only the upgraded identity can cross the next save.
#[test]
fn legacy_slot_authority() {
    const GLOBAL: jillclimb::ObjectId = jillclimb::ObjectId::new(202);
    let bytes = load("realm-35-25.textproto");
    let (checkpoint, data) = fixture(&bytes);
    let policy = Policy::permissive();
    let realm = run(Realm::restore(
        &Local,
        &policy,
        &checkpoint,
        &mut Input::new(data),
    ))
    .unwrap();
    let selected = checkpoint.trusted_legacy_object(GLOBAL);
    let handle = realm.legacy_object(selected).unwrap();
    let mut out = Output::new(Encoding::Fixed);
    let current = realm.snapshot(&mut out).unwrap();
    let copy = run(Realm::restore(&Local, &policy, &current, &mut out.input())).unwrap();
    for target in [&realm, &copy] {
        assert!(matches!(
            target.legacy_object(selected),
            Err(jillclimb::ExecutionError::Fault(Fault::InvalidState))
        ));
    }
    assert_eq!(
        copy.restored_object(current.object(handle.key()).unwrap())
            .unwrap()
            .get()
            .unwrap(),
        handle.get().unwrap()
    );
}

/// Separate current round trips from migrations so they cannot inflate
/// coverage of the historical reader.
#[test]
fn saved_realms() {
    check_empty(SNAPSHOT_VERSION);
    check_realms(SNAPSHOT_VERSION, BYTECODE_VERSION);
}

/// Migrate every previous pair, even when only the embedded bytecode changed.
#[test]
fn migrate_realms() {
    for writer in [36, 37] {
        owned_writer(writer, false);
    }
    for version in (29..SNAPSHOT_VERSION).filter(|&v| v != 31) {
        check_empty(version);
    }
    let mut previous = (26, 22);
    assert_eq!(REALMS.first(), Some(&previous));
    for &(snapshot, bytecode) in REALMS {
        // The memory mirror change landed at v32; main never wrote v31.
        assert!(
            snapshot == previous.0
                || snapshot == previous.0 + 1
                || (previous.0, snapshot) == (30, 32)
        );
        assert!(bytecode == previous.1 || bytecode == previous.1 + 1);
        previous = (snapshot, bytecode);
        if previous != (SNAPSHOT_VERSION, BYTECODE_VERSION) {
            check_realms(snapshot, bytecode);
        }
    }

    assert_eq!(
        previous,
        (SNAPSHOT_VERSION, BYTECODE_VERSION),
        "record the new writer and append it to REALMS"
    );
}

fn has_realm(case: &Case, snapshot: u32, bytecode: u32) -> bool {
    snapshot >= case.first.0
        && bytecode >= case.first.1
        && !(matches!(snapshot, 36 | 37)
            && matches!(
                case.prefix,
                "cases/iterator_limits/" | "cases/private_counter/"
            ))
}

// These previews share their mainline counterparts' header and bytecode
// versions. Trusted fixture provenance selects the layout and live charges.
fn owned_writer(writer: u32, restore_only: bool) {
    fn load_owned(writer: u32, bytes: &[u8]) -> (StoredCheckpoint, &[u8]) {
        let (header, data) = fixture(bytes);
        let checkpoint = match writer {
            36 => StoredCheckpoint::from_owned_v36(&Local, header.budget(), header.bytes()),
            37 => StoredCheckpoint::from_owned_v37(&Local, header.budget(), header.bytes()),
            _ => unreachable!(),
        }
        .unwrap();
        (checkpoint, data)
    }

    let bytes = load(&format!("empty-{writer}-owned.textproto"));
    let (checkpoint, data) = load_owned(writer, &bytes);
    if restore_only {
        jillclimb_shared::restore_only("", &checkpoint, data);
    } else {
        resume_empty(writer, &checkpoint, data);
    }
    for case in CASES.iter().filter(|case| case.first.0 <= writer) {
        let bytes = load(&format!("{}realm-{writer}-25-owned.textproto", case.prefix));
        let (checkpoint, data) = load_owned(writer, &bytes);
        if restore_only {
            jillclimb_shared::restore_only("", &checkpoint, data);
        } else {
            check_versions(Input::new(data), (writer, 25));
            resume_realm(case, &checkpoint, data);
        }
    }
    for case in HOST_CASES.iter().filter(|case| case.first.0 < writer) {
        let bytes = load(&format!("{}/realm-{writer}-25-owned.textproto", case.name));
        let (checkpoint, data) = load_owned(writer, &bytes);
        if restore_only {
            jillclimb_shared::restore_only(case.name, &checkpoint, data);
        } else {
            check_versions(Input::new(data), (writer, 25));
            (case.restore)(&checkpoint, data);
        }
    }
}

fn check_realms(snapshot: u32, bytecode: u32) {
    for case in CASES {
        if has_realm(case, snapshot, bytecode) {
            check_realm(case, snapshot, bytecode);
        }
    }
    for case in HOST_CASES {
        if snapshot < case.first.0 || bytecode < case.first.1 {
            continue;
        }
        let bytes = load(&format!(
            "{}/realm-{snapshot}-{bytecode}.textproto",
            case.name
        ));
        let (checkpoint, data) = fixture(&bytes);
        check_versions(Input::new(data), (snapshot, bytecode));
        (case.restore)(&checkpoint, data);
    }
}

fn check_realm(case: &Case, snapshot: u32, bytecode: u32) {
    let bytes = load(&format!(
        "{}realm-{snapshot}-{bytecode}.textproto",
        case.prefix
    ));
    let (checkpoint, data) = fixture(&bytes);
    check_versions(Input::new(data), (snapshot, bytecode));
    resume_realm(case, &checkpoint, data);
}

fn resume_realm(case: &Case, checkpoint: &Checkpoint, data: &[u8]) {
    let policy = Policy::permissive();
    let mut input = Input::new(data);
    let realm = run(Realm::restore(&Local, &policy, checkpoint, &mut input)).unwrap();
    let spent = checkpoint.budget().used(Resource::Fuel);
    assert!(spent > 0);
    let mut out = Output::new(Encoding::Fixed);
    let current = realm.snapshot(&mut out).unwrap();
    check_versions(out.input(), (SNAPSHOT_VERSION, BYTECODE_VERSION));
    assert_eq!(current.budget().used(Resource::Fuel), spent);
    let copy = run(Realm::restore(&Local, &policy, &current, &mut out.input())).unwrap();
    for target in [&realm, &copy] {
        assert_eq!(target.used(Resource::Fuel).unwrap(), spent);
        resume(case, target);
    }
    assert_eq!(
        realm.used(Resource::Fuel).unwrap(),
        copy.used(Resource::Fuel).unwrap()
    );
}

/// The retired no-Intl mode cannot be inferred from global properties
/// or upgraded to different Number, `BigInt` and Array locale methods.
#[test]
fn unsupported_locale_mode() {
    let bytes = load("no-intl-27.textproto");
    let (checkpoint, data) = fixture(&bytes);
    assert!(matches!(
        run(Realm::restore(
            &Local,
            &Policy::permissive(),
            &checkpoint,
            &mut Input::new(data)
        )),
        Err(SnapshotError::Record(
            SnapshotRecordError::UnsupportedLocaleMode
        ))
    ));
}

/// The v29 writer retained the callback and stack, both from the primary
/// realm, but not the borrowed adopt method from the secondary realm.
#[test]
fn missing_registration_realm() {
    let bytes = load("ambiguous-29.textproto");
    let (checkpoint, data) = fixture(&bytes);
    check_versions(Input::new(data), (29, 24));
    assert!(matches!(
        jillclimb_shared::restore_error(&checkpoint, data),
        SnapshotError::Record(SnapshotRecordError::MissingRegistrationRealm)
    ));
}

/// A saved shared block token alone cannot grant access to the block.
#[test]
fn shared_memory_requires_a_new_grant() {
    for &(snapshot, bytecode) in REALMS {
        let bytes = load(&format!("shared/realm-{snapshot}-{bytecode}.textproto"));
        let (checkpoint, data) = fixture(&bytes);
        assert!(matches!(
            jillclimb_shared::restore_error(&checkpoint, data),
            SnapshotError::Fault(Fault::MissingCapability(Capability::SharedMemory))
        ));
    }
}

/// An upgrade neither grants room for a pending job nor refunds spent fuel.
/// The old stream remains usable after the first host refuses its queue.
#[test]
fn restore_under_tighter_limits() {
    let bytes = load("realm-26-22.textproto");
    let (checkpoint, data) = fixture(&bytes);
    let mut policy = Policy::permissive();
    policy.set(Resource::Jobs, Limit::Finite(0));
    let mut input = Input::new(data);
    assert!(matches!(
        run(Realm::restore(&Local, &policy, &checkpoint, &mut input)),
        Err(SnapshotError::Fault(Fault::Exhausted(Resource::Jobs)))
    ));

    let spent = checkpoint.budget().used(Resource::Fuel);
    policy.set(Resource::Jobs, Limit::Finite(1));
    for limit in [0, spent - 1, spent, usize::MAX] {
        let mut input = Input::new(data);
        policy.set(Resource::Fuel, Limit::Finite(limit));
        let realm = run(Realm::restore(&Local, &policy, &checkpoint, &mut input)).unwrap();
        assert_eq!(realm.used(Resource::Fuel).unwrap(), spent);
        if limit > spent {
            assert!(run(realm.run_next_job()).unwrap());
        } else {
            assert!(poll(realm.run_next_job()).is_pending());
        }
    }
}

// The first retained program follows the realm flag, program count, capacity and origin.
fn check_versions(mut input: impl SnapshotReader, (snapshot, bytecode): (u32, u32)) {
    assert_eq!(input.read().unwrap(), Some(Atom::U32(snapshot)));
    input.read().unwrap().unwrap(); // secondary realms
    let Some(Atom::U32(count)) = input.read().unwrap() else {
        panic!("missing program count")
    };
    if count == 0 {
        // Pre-save collection can discard all code, e.g. temporary callbacks
        // that built DurationFormat instances. There is no bytecode header.
        assert!(snapshot >= 36);
        assert_eq!(input.read().unwrap(), Some(Atom::U32(0)));
        return;
    }
    for _ in 0..2 {
        input.read().unwrap().unwrap();
    }
    assert_eq!(input.read().unwrap(), Some(Atom::U32(bytecode)));
}

fn resume(case: &Case, realm: &Realm<'_, Local>) {
    while run(realm.run_next_job()).unwrap() {}
    for &source in case.probes {
        let check = run(compile(
            &Local,
            source,
            CompileOptions::default(),
            &Policy::permissive(),
        ))
        .unwrap();
        let result = run(realm.execute_value(&check)).unwrap();
        if let ValueHandle::String(id) = result {
            let message = realm.with_string(id, String::from_utf16_lossy).unwrap();
            panic!("failed compatibility probe: {message}");
        }
        assert_eq!(
            result,
            ValueHandle::Boolean(true),
            "{}: {source}",
            case.prefix
        );
        while run(realm.run_next_job()).unwrap() {}
    }
}

/// Neither same-version writer variants nor upgrades excuse an arbitrary cost.
/// The high source bit had no meaning for the v18 writer.
#[test]
fn damaged_programs() {
    for name in [
        "bytecode-18.textproto",
        "patterns/bytecode-23.textproto",
        "patterns/bytecode-23-main.textproto",
        "patterns/bytecode-24.textproto",
        "bindings/bytecode-24-main.textproto",
    ] {
        let (checkpoint, mut atoms) = fields(name);
        // The standalone frame and image header precede the packed payload.
        let Atom::U64(work) = atoms[11] else {
            panic!("missing work")
        };
        let mut changes = vec![
            (11, Atom::U64(work - 1), BytecodeError::WorkMismatch),
            (11, Atom::U64(work + 1), BytecodeError::WorkMismatch),
            (2, Atom::U8(3), BytecodeError::Encoding),
        ];
        if name == "bytecode-18.textproto" {
            changes.push((2, Atom::U8(0x80), BytecodeError::Encoding));
        }
        if name == "bindings/bytecode-24-main.textproto" {
            // Earlier has an implicit base constructor. v23 had no such tag.
            changes.push((1, Atom::U32(23), BytecodeError::Encoding));
        }
        for (index, value, expected) in changes {
            let old = std::mem::replace(&mut atoms[index], value);
            let mut input = Fields(atoms.iter());
            let (mut decoder, mut budget) =
                Decoder::new(&Local, &mut input, &checkpoint, &Policy::permissive(), 1).unwrap();
            assert!(
                matches!(
                    run(Image::read_snapshot(&Local, &mut budget, &mut decoder)),
                    Err(SnapshotError::Fault(Fault::Bytecode(error))) if error == expected
                ),
                "{name}: {value:?}"
            );
            atoms[index] = old;
        }
    }
}

/// A pre-key writer cannot ask the receiving host to authorize a function.
#[test]
fn damaged_function_key_version() {
    let (checkpoint, mut atoms) = fields("function_key/realm-37-25.textproto");
    atoms[0] = Atom::U32(36);
    assert!(matches!(
        run(Realm::restore_with_functions(
            &Local,
            &Policy::permissive(),
            &checkpoint,
            &mut Fields(atoms.iter()),
            |_| panic!("unkeyed snapshot requested a function grant"),
        )),
        Err(SnapshotError::Invalid)
    ));
}

/// Methods cannot point forward, name an ordinary object as their grant,
/// or claim a constructor flag inconsistent with saved proxy eligibility.
#[test]
fn damaged_host_methods() {
    use Atom::{U8, U32};

    // Object IDs pinned by this writer, independent of the current allocator.
    const METHOD_ID: u32 = 4933;
    const CONSTRUCTOR_ID: u32 = 4938;
    let (checkpoint, mut atoms) = fields("host_methods/realm-37-25.textproto");
    let constructor = atoms
        .windows(5)
        .position(|w| matches!(w, [U8(86), U32(_), U32(_), U32(0), U8(1)]))
        .unwrap();
    let context = atoms[constructor + 2];
    for (index, value) in [
        (0, U32(36)),
        (constructor + 1, U32(u32::MAX)),
        (constructor + 1, U32(METHOD_ID)),
        (constructor + 1, context),
        (constructor + 2, U32(CONSTRUCTOR_ID)),
        (constructor + 2, U32(u32::MAX)),
        (constructor + 2, U32(0)),
        (constructor + 4, U8(0)),
        (constructor + 4, U8(2)),
    ] {
        let old = std::mem::replace(&mut atoms[index], value);
        let outcome = run(Realm::restore_with_functions(
            &Local,
            &Policy::permissive(),
            &checkpoint,
            &mut Fields(atoms.iter()),
            |_| panic!("invalid method requested a grant"),
        ));
        assert!(matches!(
            outcome,
            Err(SnapshotError::Invalid | SnapshotError::Record(_))
        ));
        atoms[index] = old;
    }
}

/// A pre-GC writer retained both members of every revoked pair.
#[test]
fn damaged_pre_gc_proxy_pair() {
    use Atom::{U8, U32};

    const CLEARED_PROXY: [Atom; 3] = [U8(82), U8(0), U8(0)];
    const CLEARED_REVOKER: [Atom; 2] = [U8(83), U8(0)];
    // The revoker's header contains its slot tag, extensibility flag
    // and a present function prototype.
    const HEADER_ATOMS: usize = 4;
    const REVOKER_OFFSET: usize = CLEARED_PROXY.len() + HEADER_ATOMS;
    const LIST_FORMAT: Atom = U8(78);
    const BOXED_BOOLEAN: Atom = U8(4);

    let policy = Policy::permissive();
    let (checkpoint, mut atoms) = fields("retained/realm-35-25.textproto");
    let proxy = atoms
        .windows(REVOKER_OFFSET + CLEARED_REVOKER.len())
        .position(|w| {
            matches!(
                w.strip_prefix(&CLEARED_PROXY)
                    .and_then(|rest| rest.strip_suffix(&CLEARED_REVOKER)),
                Some([U8(4), U8(1), U8(1), U32(_)])
            )
        })
        .unwrap();
    let revoker = proxy + REVOKER_OFFSET;
    // Each replacement accepts the same payload, so framing and slot
    // positions stay intact while one cleared object loses its partner.
    for (index, replacement) in [(proxy, LIST_FORMAT), (revoker, BOXED_BOOLEAN)] {
        let old = std::mem::replace(&mut atoms[index], replacement);
        let mut input = Fields(atoms.iter());
        assert!(matches!(
            run(Realm::restore(&Local, &policy, &checkpoint, &mut input)),
            Err(SnapshotError::Record(SnapshotRecordError::Reference))
        ));
        atoms[index] = old;
    }
}

/// Corruption cannot turn a shared buffer into an unknown backing store,
/// forge a completed promise result or cross an element chain's bounds.
#[test]
fn damaged_realms() {
    use Atom::{U8, U32, U64};

    let policy = Policy::permissive();
    let (checkpoint, mut atoms) = fields("buffers/realm-27-23.textproto");
    // The only shared buffer has 16 bytes and a maximum of 32.
    let buffer = atoms
        .windows(5)
        .position(|w| w == [U8(1), U64(16), U8(1), U64(32), U8(0)])
        .unwrap();
    atoms[buffer + 4] = U8(4);
    assert!(matches!(
        run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut Fields(atoms.iter())
        )),
        Err(SnapshotError::Record(SnapshotRecordError::Flag))
    ));

    let (checkpoint, mut atoms) = fields("jobs/realm-27-23.textproto");
    // The closed Promise.allSettled group already has a fulfilled first
    // element. Its links are object IDs, not positions in this stream.
    let head = atoms
        .windows(8)
        .position(|w| {
            matches!(
                w,
                [U8(15), U8(6), U32(_), U8(1), U32(_), U32(_), U8(1), U8(1)]
            )
        })
        .unwrap();
    // Unknown element tags and invalid flags are framing errors. Bad
    // references and impossible settlements are errors in the decoded graph.
    for (index, value, expected) in [
        (head + 3, U8(4), Some(SnapshotRecordError::ValueTag)),
        (head + 6, U8(2), Some(SnapshotRecordError::Flag)),
        (head + 5, U32(0), None),
        (head + 7, U8(3), None),
    ] {
        let old = std::mem::replace(&mut atoms[index], value);
        let mut reader = Fields(atoms.iter());
        let error = run(Realm::restore(&Local, &policy, &checkpoint, &mut reader))
            .err()
            .unwrap();
        match expected {
            Some(kind) => assert!(matches!(error, SnapshotError::Record(actual) if actual == kind)),
            None => assert!(matches!(error, SnapshotError::Invalid)),
        }
        atoms[index] = old;
    }
}

/// A verified cache may alias the same pool bytes as UTF-16 and bigint
/// limbs. Even the unused tail must survive a trip through the test host.
#[test]
fn shared_literal_pool() {
    let options = CompileOptions::default();
    let policy = Policy::permissive();
    let records = vec![
        CacheRecord::Header(CacheHeader {
            version: BYTECODE_VERSION,
            options,
            source_bytes: 0,
            layout: Layout {
                registers: 1,
                constants: 3,
                instructions: 2,
            },
            sections: Sections {
                text_units: 3,
                functions: 0,
                module_entries: 0,
            },
        }),
        CacheRecord::Unit(0xd800),
        CacheRecord::Unit(1),
        CacheRecord::Unit(42),
        CacheRecord::Constant(Constant::String(Text { start: 0, len: 1 })),
        CacheRecord::Constant(Constant::BigInt(Limbs { start: 0, len: 1 })),
        CacheRecord::Constant(Constant::String(Text { start: 0, len: 1 })),
        CacheRecord::Instruction(Instruction::LoadConstant {
            dst: Register(0),
            constant: ConstantId(2),
        }),
        CacheRecord::Instruction(Instruction::Return { src: Register(0) }),
    ];
    let program = run(import_cache(
        &Local,
        "",
        options,
        &policy,
        &mut FrozenCache(records.into_iter()),
    ))
    .unwrap();
    let mut budget = Budget::new(&policy);
    budget
        .spend(&Local, Resource::MemoryBytes, program.byte_len())
        .unwrap();
    let mut stream = jillclimb_fixture_text::Text::default();
    let mut encoder = Encoder::new(&Local, &mut stream, &budget, 1).unwrap();
    program.write_snapshot(&mut encoder).unwrap();
    let saved = encoder.finish().unwrap();
    let file = stream.encode(&saved);
    jillclimb_fixture_text::verify(&file);
    let (checkpoint, data) = fixture(&file);
    let restored = read_packed(&checkpoint, data);
    for id in [ConstantId(0), ConstantId(1), ConstantId(2)] {
        assert_eq!(restored.constant(id), program.constant(id));
    }
}

/// The test codec keeps raw non-scalar UTF-16 and every binary64 bit.
/// A missing field or the wrong width is never silently defaulted.
#[test]
fn text_fields() {
    let mut input=Input::new(br#"realm {
  version: 4294967295
  secondary_realms: true
  heap {
    utf16_count: 1
    slot { id: 0 kind: SLOT_STRING string_end: 1 utf16_le: "\x00\xd8" }
    slot { id: 1 kind: SLOT_BOUND_ARGUMENT bound_argument { tag: NUMBER number_bits: 18446744073709551615 } }
  }
}
"#);
    for expected in [
        Atom::U32(u32::MAX),
        Atom::U8(1),
        Atom::U32(1),
        Atom::U16(0xd800),
        Atom::U8(1),
        Atom::U32(1),
        Atom::U8(7),
        Atom::U8(4),
        Atom::U64(u64::MAX),
    ] {
        assert_eq!(input.read().unwrap(), Some(expected));
    }
    assert_eq!(input.read().unwrap(), None);
    for bad in [
        "realm { version: 4294967296 }\n",
        "realm { secondary_realms: 1 }\n",
        "realm { unknown: 0 }\n",
        "realm { version: 1 version: 2 }\n",
        "realm { version: -1 }\n",
        "realm { version: 1\n",
        "realm { version: 1 }",
        "realm { heap { slot { id: 0 kind: UNKNOWN } } }\n",
    ] {
        assert!(Input::new(bad.as_bytes()).read().is_err(), "{bad:?}");
    }
}

/// A valid old prefix is not enough to publish a realm. Distinguish a
/// truncated text row from a complete stream followed by another writer's data.
#[test]
fn damaged_framing() {
    let policy = Policy::permissive();
    for &(snapshot, bytecode) in REALMS {
        let bytes = load(&format!("realm-{snapshot}-{bytecode}.textproto"));
        let (checkpoint, data) = fixture(&bytes);
        let restore = |stream: &[u8]| {
            let mut input = Input::new(stream);
            run(Realm::restore(&Local, &policy, &checkpoint, &mut input)).err()
        };
        assert!(matches!(
            restore(&data[..data.len() - 1]),
            Some(SnapshotError::Codec(_))
        ));
        assert!(matches!(
            restore(&[data, data].concat()),
            Some(SnapshotError::Trailing)
        ));
        assert!(restore(data).is_none());
    }
}

/// The script and its retained direct eval must come from the same v35
/// writer. Neither interpretation can authorize a hybrid realm.
#[test]
fn damaged_v35_writer_pair() {
    use Atom::{U8, U32, U64};

    for (saved, other) in [(24, 25), (25, 24)] {
        let (checkpoint, mut atoms) = fields(&format!("dynamic/realm-35-{saved}.textproto"));
        // Strict eval with surrogate markers and a 40-byte source.
        let eval = atoms
            .windows(4)
            .position(|row| row == [U32(saved), U8(130), U8(1), U64(40)])
            .unwrap();
        assert_eq!(atoms[5], U32(saved));
        assert!(eval > 5);
        atoms[eval] = U32(other);
        assert!(matches!(
            run(Realm::restore(
                &Local,
                &Policy::permissive(),
                &checkpoint,
                &mut Fields(atoms.iter()),
            )),
            Err(SnapshotError::Version)
        ));
    }
}

/// Private retirement and shared growth behave the same across a checkpoint.
#[test]
fn restored_mirror_grants() {
    jillclimb_shared::check_mirror_grants();
}
