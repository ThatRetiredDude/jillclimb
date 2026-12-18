#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::convert::Infallible;
use std::error::Error;
use std::slice::Iter;
use std::sync::{Arc, Mutex};

use jillclimb::bytecode::{
    BYTECODE_VERSION, BytecodeError, Constant, ConstantId, Cursor, Declaration, Function,
    FunctionId, FunctionKind, Instruction, Layout, ModuleEntry, OLDEST_BYTECODE_VERSION,
    ObjectCheck, Register, Sections, Target, Text,
};
use jillclimb::{
    Budget, CacheError, CacheHeader, CacheReader, CacheRecord, CacheRecordError, Capability,
    CompileOptions, ExecutionError, ExtensionHost, Fault, Goal, Host, Limit, Policy, Realm,
    Resource, Value, compile, export_cache, import_cache,
};
use jillclimb_cache::import_with_budget;
use jillclimb_host::{Local, run};

use jillclimb_snapshot_examples::{Encoding, Output};

const RETURN: CacheRecord<'static> =
    CacheRecord::Instruction(Instruction::Return { src: Register(0) });

struct Services {
    timer: RecordedClock,
    source: RecordedEntropy,
}

impl Default for Services {
    fn default() -> Self {
        let events = Arc::new(Mutex::new(Vec::new()));
        Self {
            timer: RecordedClock {
                events: Arc::clone(&events),
                millis: 17,
            },
            source: RecordedEntropy(events),
        }
    }
}

impl Host for Services {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl jillclimb::ClockHost<TryReserveError> for Services {
    type Clock = RecordedClock;

    fn clock(&self) -> &Self::Clock {
        &self.timer
    }
}

struct RecordedClock {
    events: Arc<Mutex<Vec<Capability>>>,
    millis: i64,
}

impl jillclimb::Clock for RecordedClock {
    type Error = TryReserveError;

    async fn utc_millis(&self) -> Result<Option<i64>, Self::Error> {
        self.events.lock().unwrap().push(Capability::Clock);
        Ok(Some(self.millis))
    }
}

impl jillclimb::EntropyHost<TryReserveError> for Services {
    type Entropy = RecordedEntropy;

    fn entropy(&self) -> &Self::Entropy {
        &self.source
    }
}

struct RecordedEntropy(Arc<Mutex<Vec<Capability>>>);

impl jillclimb::Entropy for RecordedEntropy {
    type Error = TryReserveError;

    async fn random_bits(&self) -> Result<Option<u64>, Self::Error> {
        self.0.lock().unwrap().push(Capability::Random);
        Ok(Some(1 << 63))
    }
}

impl ExtensionHost for Services {}

jillclimb_host::implement_storage!(Services; clock, entropy);

struct Tape<'a> {
    records: Iter<'a, CacheRecord<'a>>,
    reads: usize,
}

impl<'a> Tape<'a> {
    fn new(records: &'a [CacheRecord<'a>]) -> Self {
        Self {
            records: records.iter(),
            reads: 0,
        }
    }
}

impl CacheReader for Tape<'_> {
    type Error = Infallible;

    fn next_record(&mut self) -> Result<Option<CacheRecord<'_>>, Self::Error> {
        self.reads += 1;
        Ok(self.records.next().copied())
    }
}

fn header(source: &str) -> CacheHeader {
    CacheHeader {
        version: BYTECODE_VERSION,
        options: CompileOptions::default(),
        layout: Layout {
            registers: 1,
            constants: 0,
            instructions: 1,
        },
        sections: Sections::default(),
        source_bytes: source.len(),
    }
}

fn reject(source: &str, records: &[CacheRecord<'_>]) -> CacheError<TryReserveError, Infallible> {
    let mut budget = Budget::new(&Policy::default());
    let error = run(import_with_budget(
        &Local,
        &mut budget,
        source,
        CompileOptions::default(),
        &mut Tape::new(records),
    ))
    .err()
    .unwrap();
    assert_eq!(budget.used(Resource::MemoryBytes), 0);
    error
}

/// Compiled and imported functions retain source and literal pool data.
/// Execution always uses the receiving realm's limits.
#[test]
fn isolated_reuse() {
    let source = include_str!("cache_cases/isolated_reuse.js");
    let options = CompileOptions::default();
    let policy = Policy::default();
    let temporary = source.to_owned();
    let original = run(compile(&Local, &temporary, options, &policy)).unwrap();
    drop(temporary);
    let imported = run(import_cache(
        &Local,
        source,
        options,
        &policy,
        &mut export_cache(&original),
    ))
    .unwrap();
    assert!(imported.sections().functions > 0);
    assert!(imported.sections().text_units > 0);
    assert_eq!(original.source(), imported.source());
    let mut budget = Budget::new(&policy);
    assert!(
        original
            .borrowed()
            .unwrap()
            .identical(&Local, &mut budget, &imported.borrowed().unwrap())
            .unwrap()
    );
    assert_eq!(original.verify_work(), imported.verify_work());
    for program in [&original, &imported] {
        let realm = Realm::new(&Local, &policy);
        let Value::String(id) = run(realm.execute(program)).unwrap() else {
            panic!("expected string");
        };
        realm
            .with_string(id, |units| assert_eq!(units, [0xd800, 0xd83d, 0xde80]))
            .unwrap();
    }
    drop(original);
    for resource in [Resource::Fuel, Resource::VerifyWork] {
        let mut restricted = Policy::permissive();
        restricted.set(resource, Limit::Finite(0));
        let realm = Realm::new(&Local, &restricted);
        if matches!(resource, Resource::Fuel | Resource::MemoryBytes) {
            assert!(jillclimb_host::poll(realm.execute(&imported)).is_pending());
        } else {
            assert!(matches!(
                run(realm.execute(&imported)),
                Err(ExecutionError::Fault(Fault::Exhausted(which))) if which == resource
            ));
        }
    }
}

/// A valid cache header and source can describe different verified programs.
/// Comparing complete images consumes fuel from the receiving instance.
#[test]
fn identical_source_does_not_prove_identical_code() {
    let mut h = header("");
    h.options.goal = Goal::Module;
    let load = |instruction| {
        run(import_cache(
            &Local,
            "",
            h.options,
            &Policy::default(),
            &mut Tape::new(&[CacheRecord::Header(h), instruction]),
        ))
        .unwrap()
    };
    let first = load(RETURN);
    let second = load(CacheRecord::Instruction(Instruction::Throw {
        src: Register(0),
    }));
    let first = first.borrowed().unwrap();
    let second = second.borrowed().unwrap();
    assert_eq!(first.source(), second.source());
    for mut policy in [Policy::default(), Policy::permissive()] {
        assert!(
            !first
                .identical(&Local, &mut Budget::new(&policy), &second)
                .unwrap()
        );
        let required = first.byte_len() + 1;
        policy.set(Resource::Fuel, Limit::Finite(required));
        assert!(
            first
                .identical(&Local, &mut Budget::new(&policy), &first)
                .unwrap()
        );
        policy.set(Resource::Fuel, Limit::Finite(required - 1));
        assert!(matches!(
            first.identical(&Local, &mut Budget::new(&policy), &first),
            Err(Fault::Exhausted(Resource::Fuel))
        ));
    }
}

/// Compilation and import cannot call or grant clock and random services.
/// Host effects and guest exceptions agree across fresh and cached code.
#[test]
fn capabilities_belong_to_the_realm() {
    let policy = Policy::permissive();
    let options = CompileOptions::default();
    let source = include_str!("cache_cases/capabilities_belong_to_the_realm.js");
    let producer = Services::default();
    let compiled = run(compile(&producer, source, options, &policy)).unwrap();
    let imported = run(import_cache(
        &producer,
        source,
        options,
        &policy,
        &mut export_cache(&compiled),
    ))
    .unwrap();
    assert!(producer.source.0.lock().unwrap().is_empty());
    for program in [&compiled, &imported] {
        let host = Services::default();
        let granted = Realm::new(&host, &Policy::default());
        assert!(matches!(
            run(granted.execute(program)),
            Err(ExecutionError::Exception(Value::Number(34.5)))
        ));
        assert_eq!(
            host.source.0.lock().unwrap().as_slice(),
            [Capability::Clock, Capability::Random, Capability::Clock]
        );
        let denied = Realm::new(&Local, &policy);
        assert!(matches!(
            run(denied.execute(program)),
            Err(ExecutionError::Fault(Fault::MissingCapability(
                Capability::Clock
            )))
        ));
    }
}

/// Source chunks are byte strings, so a codec may split even a single
/// character. Empty input has no chunks and EOF is stable.
#[test]
fn source_chunks() {
    for source in ["", "//💡α"] {
        let h = header(source);
        let mut records = vec![CacheRecord::Header(h)];
        for byte in source.as_bytes().chunks(1) {
            records.push(CacheRecord::Source(byte));
        }
        records.push(RETURN);
        let mut tape = Tape::new(&records);
        let program = run(import_cache(
            &Local,
            source,
            h.options,
            &Policy::default(),
            &mut tape,
        ))
        .unwrap();
        assert_eq!(tape.reads, records.len() + 1);
        assert_eq!(program.source(), Some(source));
        let mut export = export_cache(&program);
        assert_eq!(export.next_record().unwrap(), Some(CacheRecord::Header(h)));
        if !source.is_empty() {
            assert_eq!(
                export.next_record().unwrap(),
                Some(CacheRecord::Source(source.as_bytes()))
            );
        }
        assert_eq!(export.next_record().unwrap(), Some(RETURN));
        assert_eq!(export.next_record().unwrap(), None);
        assert_eq!(export.next_record().unwrap(), None);
    }
}

/// Module requests are typed literal references. No host module, capability
/// or linked environment crosses the cache boundary.
#[test]
fn module_records() {
    let source = include_str!("cache_cases/module_records.js");
    let mut h = header(source);
    h.options.goal = Goal::Module;
    h.sections.module_entries = 1;
    h.sections.text_units = 1;
    h.layout.constants = 1;
    let records = [
        CacheRecord::Header(h),
        CacheRecord::Source(source.as_bytes()),
        CacheRecord::Unit(120),
        CacheRecord::Constant(Constant::String(Text { start: 0, len: 1 })),
        CacheRecord::ModuleEntry(ModuleEntry::Request {
            specifier: ConstantId(0),
        }),
        RETURN,
    ];
    let p = run(import_cache(
        &Local,
        source,
        h.options,
        &Policy::default(),
        &mut Tape::new(&records),
    ))
    .unwrap();
    let mut exported = export_cache(&p);
    for expected in records {
        assert_eq!(exported.next_record().unwrap(), Some(expected));
    }
    assert_eq!(exported.next_record().unwrap(), None);
    let mut wrong = records;
    wrong[4] = CacheRecord::ModuleEntry(ModuleEntry::Request {
        specifier: ConstantId(1),
    });
    let result = run(import_cache(
        &Local,
        source,
        h.options,
        &Policy::default(),
        &mut Tape::new(&wrong),
    ));
    let error = result.err().unwrap();
    assert_eq!(
        error,
        CacheError::Fault(Fault::Bytecode(BytecodeError::Module))
    );
    assert_eq!(error.to_string(), "invalid bytecode module declaration");
}

/// Callers must use a supported version, exact options and source bytes. Checking
/// the source length alone would admit the same-size replacement below.
#[test]
fn compatibility() {
    let h = header("1");
    let mut changed = h;
    for version in [
        0,
        OLDEST_BYTECODE_VERSION - 1,
        BYTECODE_VERSION + 1,
        u32::MAX,
    ] {
        changed.version = version;
        let error = reject("1", &[CacheRecord::Header(changed)]);
        assert_eq!(error, CacheError::Version);
        assert!(error.source().is_none());
        assert_eq!(error.to_string(), "incompatible bytecode version");
    }
    changed = h;
    changed.options.goal = Goal::Module;
    assert_eq!(
        reject("1", &[CacheRecord::Header(changed)]),
        CacheError::Options
    );
    changed = h;
    changed.options.strict = true;
    assert_eq!(
        reject("1", &[CacheRecord::Header(changed)]),
        CacheError::Options
    );
    changed = h;
    changed.source_bytes = usize::MAX;
    assert_eq!(
        reject("1", &[CacheRecord::Header(changed)]),
        CacheError::Source
    );
    for source in [b"2".as_slice(), b"\xff", b"12"] {
        assert_eq!(
            reject(
                "1",
                &[CacheRecord::Header(h), CacheRecord::Source(source), RETURN]
            ),
            CacheError::Source
        );
    }
}

/// Each historical step costs one unit per instruction on import only.
/// The first step must not run without credit or bypass source verification.
#[test]
fn migration_budget() {
    let source = include_str!("cache_cases/migration_budget.js");
    let other = include_str!("cache_cases/migration_budget_other.js");
    assert_eq!(source.len(), other.len());
    let mut h = header(source);
    h.layout.instructions = 3;
    for version in OLDEST_BYTECODE_VERSION..=BYTECODE_VERSION {
        h.version = version;
        let records = [
            CacheRecord::Header(h),
            CacheRecord::Source(source.as_bytes()),
            CacheRecord::Instruction(Instruction::NewObject { dst: Register(0) }),
            CacheRecord::Instruction(Instruction::RequireObject {
                src: Register(0),
                kind: ObjectCheck::Object,
            }),
            RETURN,
        ];
        assert_eq!(reject(other, &records), CacheError::Source);
        let migration = 3 * usize::try_from(BYTECODE_VERSION - version).unwrap();
        let work = 1 + source.len() + migration + 4;
        for limit in [0, work - 1, work, usize::MAX] {
            let mut policy = Policy::permissive();
            policy.set(Resource::VerifyWork, Limit::Finite(limit));
            let mut budget = Budget::new(&policy);
            let mut tape = Tape::new(&records);
            let imported = run(import_with_budget(
                &Local,
                &mut budget,
                source,
                h.options,
                &mut tape,
            ));
            if limit < work {
                assert_eq!(
                    imported.err(),
                    Some(CacheError::Fault(Fault::Exhausted(Resource::VerifyWork)))
                );
                assert!(tape.reads <= 1);
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
                continue;
            }
            let program = imported.unwrap();
            assert_eq!(budget.used(Resource::VerifyWork), work);
            assert_eq!(program.verify_work(), 4);
            let Some(CacheRecord::Header(upgraded)) = export_cache(&program).next_record().unwrap()
            else {
                panic!("missing cache header");
            };
            assert_eq!(
                upgraded,
                CacheHeader {
                    version: BYTECODE_VERSION,
                    ..h
                }
            );
        }
    }
}

/// Typed caches must reject the v24 constructor tag before reading the body.
#[test]
fn historical_constructor_tag() {
    let mut h = header("");
    h.layout.instructions = 2;
    h.sections.functions = 1;
    for version in OLDEST_BYTECODE_VERSION..24 {
        h.version = version;
        let records = [
            CacheRecord::Header(h),
            CacheRecord::Function(Function {
                kind: FunctionKind::DefaultBase,
                strict: true,
                entry: Target(1),
                registers: 1,
                length: 0,
                name: None,
                source_start: 0,
                source_end: 0,
            }),
        ];
        assert_eq!(
            reject("", &records),
            CacheError::Fault(Fault::Bytecode(BytecodeError::Encoding))
        );
    }
}

/// A v21 instruction cannot use v22 diagnostic selectors, even in dead
/// code. Passing migration must still run the ordinary operand verifier.
#[test]
fn historical_instructions() {
    let mut h = header("");
    h.layout.instructions = 3;
    let src = Register(0);
    for version in OLDEST_BYTECODE_VERSION..22 {
        h.version = version;
        let malformed = |op| {
            reject(
                "",
                &[
                    CacheRecord::Header(h),
                    RETURN,
                    CacheRecord::Instruction(op),
                    RETURN,
                ],
            )
        };
        for op in [
            Instruction::RequireObject {
                src,
                kind: ObjectCheck::Iterator,
            },
            Instruction::RequireCoercible {
                src,
                property: ConstantId(0),
            },
            Instruction::PatternNext {
                src,
                start: 0,
                end: 1,
            },
        ] {
            assert_eq!(
                malformed(op),
                CacheError::Fault(Fault::Bytecode(BytecodeError::Encoding))
            );
        }
        assert_eq!(
            malformed(Instruction::RequireObject {
                src: Register(1),
                kind: ObjectCheck::Object
            }),
            CacheError::Fault(Fault::Bytecode(BytecodeError::Operand))
        );
    }
}

/// Internal evaluation goals are denied even if the caller and cache agree.
#[test]
fn eval_is_private() {
    let mut h = header("");
    h.options.goal = Goal::Eval;
    let records = [CacheRecord::Header(h), RETURN];
    assert_eq!(reject("", &records), CacheError::Options);
    for policy in [Policy::default(), Policy::permissive()] {
        let mut tape = Tape::new(&records);
        let result = run(import_cache(&Local, "", h.options, &policy, &mut tape));
        assert_eq!(result.err(), Some(CacheError::Options));
        assert_eq!(tape.reads, 0);
    }
}

/// The record reader reports how framing failed and releases any partial program.
#[test]
fn malformed() {
    use CacheRecordError::{EmptySource, Layout, Order, Trailing, Truncated};

    let h = CacheRecord::Header(header("1"));
    let source = CacheRecord::Source(b"1");
    let mut invalid = header("1");
    invalid.layout.instructions = 0;
    for (records, cause) in [
        (&[][..], Truncated),
        (&[source], Order),
        (&[CacheRecord::Header(invalid)], Layout),
        (&[h], Truncated),
        (&[h, RETURN], Order),
        (&[h, source], Truncated),
        (&[h, source, h], Order),
        (&[h, CacheRecord::Source(b""), source, RETURN], EmptySource),
        (&[h, source, RETURN, RETURN], Trailing),
        (&[h, source, CacheRecord::Unit(0), RETURN], Order),
    ] {
        let error = reject("1", records);
        assert_eq!(error, CacheError::Record(cause));
        assert_eq!(error.source().unwrap().downcast_ref(), Some(&cause));
        assert_eq!(error.to_string(), cause.to_string());
    }
}

/// No table can consume a record of another kind. Failure stops at that
/// record and releases both the reader and the reserved bytecode buffer.
#[test]
fn section_boundaries() {
    let mut units = header("");
    units.sections.text_units = 1;
    let mut constants = header("");
    constants.layout.constants = 1;
    let mut functions = header("");
    functions.sections.functions = 1;
    functions.layout.instructions = 2;
    let mut entries = header("");
    entries.options.goal = Goal::Module;
    entries.sections.module_entries = 1;
    for policy in [Policy::default(), Policy::permissive()] {
        for h in [units, constants, functions, entries] {
            let records = [CacheRecord::Header(h), RETURN, RETURN];
            let mut reader = Tape::new(&records);
            let mut budget = Budget::new(&policy);
            let result = run(import_with_budget(
                &Local,
                &mut budget,
                "",
                h.options,
                &mut reader,
            ));
            assert_eq!(
                result.err(),
                Some(CacheError::Record(CacheRecordError::Order))
            );
            assert_eq!(reader.reads, 2);
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// Even an unreachable instruction reports its original structural failure
/// through the public cache error chain and publishes no executable.
#[test]
fn invalid_operands() {
    let mut h = header("");
    h.layout.instructions = 3;
    for (bad, expected) in [
        (
            Instruction::Jump {
                target: Target(u32::MAX),
            },
            BytecodeError::ControlFlow,
        ),
        (
            Instruction::Return { src: Register(1) },
            BytecodeError::Operand,
        ),
        (
            Instruction::LoadConstant {
                dst: Register(0),
                constant: ConstantId(0),
            },
            BytecodeError::Operand,
        ),
        (
            Instruction::Handler {
                dst: Register(1),
                scopes: 0,
                target: Target(2),
            },
            BytecodeError::Operand,
        ),
        (
            Instruction::Handler {
                dst: Register(0),
                scopes: 0,
                target: Target(1),
            },
            BytecodeError::ControlFlow,
        ),
    ] {
        let error = reject(
            "",
            &[
                CacheRecord::Header(h),
                RETURN,
                CacheRecord::Instruction(bad),
                RETURN,
            ],
        );
        assert_eq!(error, CacheError::Fault(Fault::Bytecode(expected)));
        assert_eq!(error.to_string(), expected.to_string());
        let cause = error.source().unwrap().source().unwrap();
        assert_eq!(cause.downcast_ref::<BytecodeError>(), Some(&expected));
        assert!(cause.source().is_none());
    }
}

/// Every declared requirement is checked before reading a body record.
/// Both presets enforce zero and inclusive boundaries without double charging.
#[test]
fn quotas() {
    let h = header("0");
    let records = [CacheRecord::Header(h), CacheRecord::Source(b"0"), RETURN];
    let bytes = h.layout.byte_len(h.source_bytes, h.sections).unwrap();
    let minimum = h.layout.minimum_work(h.sections, h.options.goal).unwrap();
    let reference = run(import_cache(
        &Local,
        "0",
        h.options,
        &Policy::default(),
        &mut Tape::new(&records),
    ))
    .unwrap();
    for base in [Policy::default(), Policy::permissive()] {
        for (resource, amount) in [
            (Resource::VerifyWork, 2 + reference.verify_work()),
            (Resource::MemoryBytes, bytes),
        ] {
            for limit in [0, amount - 1, amount] {
                let mut policy = base.clone();
                policy.set(resource, Limit::Finite(limit));
                let mut budget = Budget::new(&policy);
                let mut tape = Tape::new(&records);
                let result = run(import_with_budget(
                    &Local,
                    &mut budget,
                    "0",
                    h.options,
                    &mut tape,
                ));
                if limit == amount {
                    let program = result.unwrap();
                    assert_eq!(budget.used(Resource::VerifyWork), 2 + program.verify_work());
                    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
                    drop(program);
                    budget
                        .release::<Infallible>(Resource::MemoryBytes, bytes)
                        .unwrap();
                } else {
                    assert_eq!(
                        result.err(),
                        Some(CacheError::Fault(Fault::Exhausted(resource)))
                    );
                    if resource != Resource::VerifyWork || limit < 2 + minimum {
                        assert!(tape.reads <= 1);
                    }
                }
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
            }
        }
    }
}

/// Structural bounds do not establish that a saved binding was initialized
/// or is still in scope. Each use must check both before touching guest state.
#[test]
fn saved_reference_lifetime() {
    let mut info = header("");
    info.layout = Layout {
        registers: 3,
        constants: 1,
        instructions: 7,
    };
    info.sections.text_units = 1;
    let dst = Register(0);
    let name = ConstantId(0);
    let reference = Cursor(0);
    for op in [
        Instruction::GetResolved {
            dst,
            reference,
            strict: false,
        },
        Instruction::WithBase { dst, reference },
        Instruction::PutResolved {
            reference,
            value: dst,
            strict: false,
        },
    ] {
        let resolve = Instruction::ResolveName {
            dst: reference,
            name,
        };
        let leave = Instruction::LeaveScope;
        let omit = Instruction::Move { dst, src: dst };
        for policy in [Policy::default(), Policy::permissive()] {
            let execute = |[first, second, third]: [Instruction; 3]| {
                let records = [
                    CacheRecord::Header(info),
                    CacheRecord::Unit(u16::from(b'x')),
                    CacheRecord::Constant(Constant::String(Text { start: 0, len: 1 })),
                    CacheRecord::Instruction(Instruction::EnterScope),
                    CacheRecord::Instruction(Instruction::Declare {
                        name,
                        kind: Declaration::Let,
                    }),
                    CacheRecord::Instruction(Instruction::Initialize { name, src: dst }),
                    CacheRecord::Instruction(first),
                    CacheRecord::Instruction(second),
                    CacheRecord::Instruction(third),
                    RETURN,
                ];
                let program = run(import_cache(
                    &Local,
                    "",
                    info.options,
                    &policy,
                    &mut Tape::new(&records),
                ))
                .unwrap();
                run(Realm::new(&Local, &policy).execute(&program))
            };
            assert_eq!(execute([resolve, op, leave]).unwrap(), Value::Undefined);
            for invalid in [[omit, op, leave], [resolve, leave, op]] {
                assert!(matches!(
                    execute(invalid),
                    Err(ExecutionError::Fault(Fault::InvalidState))
                ));
            }
        }
    }
}

/// In-bounds string operands still need literal grammar verification,
/// including after a return. Cache provenance is a separate host policy.
#[test]
fn unreachable_patterns() {
    let operation = CacheRecord::Instruction(Instruction::RegExp {
        dst: Register(0),
        pattern: ConstantId(0),
        flags: ConstantId(1),
    });
    let mut h = header("0");
    h.layout.instructions = 3;
    h.layout.constants = 2;
    for (pattern, flags, valid) in [
        ("🪁", "ug", true),
        (r"\/", "", true),
        (r"\1(x)", "u", true),
        (r"(?i:x)\1", "u", false),
        (r"\k<missing>(?<x>a)", "v", false),
        ("[/]", "u", true),
        ("", "", false),
        ("a/b", "", false),
        ("a\n", "u", false),
        ("[", "", false),
        ("*", "", false),
        (r"\2(a)", "u", false),
        ("a", "gg", false),
        ("a", "vu", false),
        ("a", "q", false),
        ("a", "ŧ", false),
    ] {
        let body = u32::try_from(pattern.encode_utf16().count()).unwrap();
        let letters = u32::try_from(flags.encode_utf16().count()).unwrap();
        h.sections.text_units = body + letters;
        let mut records = vec![CacheRecord::Header(h), CacheRecord::Source(b"0")];
        for unit in pattern.encode_utf16().chain(flags.encode_utf16()) {
            records.push(CacheRecord::Unit(unit));
        }
        records.extend([
            CacheRecord::Constant(Constant::String(Text {
                start: 0,
                len: body,
            })),
            CacheRecord::Constant(Constant::String(Text {
                start: body,
                len: letters,
            })),
            RETURN,
            operation,
            RETURN,
        ]);
        if valid {
            run(import_cache(
                &Local,
                "0",
                h.options,
                &Policy::default(),
                &mut Tape::new(&records),
            ))
            .unwrap();
        } else {
            let error = reject("0", &records);
            assert_eq!(error.to_string(), "invalid bytecode regular expression");
            assert_eq!(
                error,
                CacheError::Fault(Fault::Bytecode(BytecodeError::Pattern)),
                "{pattern:?} {flags}"
            );
        }
    }
}

/// Unreachable Annex B.3.9 throws remain illegal in strict imported code.
/// In sloppy code the instruction terminates and its handler edge is checked.
#[test]
fn invalid_call_target() {
    let op = CacheRecord::Instruction(Instruction::InvalidAssignmentTarget);
    let mut h = header("");
    h.layout.instructions = 2;
    for policy in [Policy::default(), Policy::permissive()] {
        for options in [
            CompileOptions::default(),
            CompileOptions {
                strict: true,
                goal: Goal::Script,
            },
            CompileOptions {
                strict: false,
                goal: Goal::Module,
            },
        ] {
            let records = [
                CacheRecord::Header(CacheHeader { options, ..h }),
                RETURN,
                op,
            ];
            let result = run(import_cache(
                &Local,
                "",
                options,
                &policy,
                &mut Tape::new(&records),
            ));
            if options == CompileOptions::default() {
                assert!(result.is_ok());
            } else {
                assert!(matches!(
                    result,
                    Err(CacheError::Fault(Fault::Bytecode(BytecodeError::Operand)))
                ));
            }
        }
    }
    h.layout.instructions = 4;
    let records = [
        CacheRecord::Header(h),
        CacheRecord::Instruction(Instruction::Handler {
            target: Target(2),
            scopes: 0,
            dst: Register(0),
        }),
        op,
        CacheRecord::Instruction(Instruction::LeaveScope),
        RETURN,
    ];
    assert_eq!(
        reject("", &records),
        CacheError::Fault(Fault::Bytecode(BytecodeError::ControlFlow))
    );
}

/// Import preserves binary64 payloads and charges the full verification cost.
#[test]
fn negative_zero_and_verification_cost() {
    let mut h = header("-0");
    h.layout.constants = 1;
    h.layout.instructions = 2;
    let records = [
        CacheRecord::Header(h),
        CacheRecord::Source(b"-0"),
        CacheRecord::Constant(Constant::Number(-0.0)),
        CacheRecord::Instruction(Instruction::LoadConstant {
            dst: Register(0),
            constant: ConstantId(0),
        }),
        RETURN,
    ];
    // One header, two source bytes and four structural units.
    let work = 7;
    for policy in [Policy::default(), Policy::permissive()] {
        for limit in [0, work - 1, work, work + 1] {
            let mut limited = policy.clone();
            limited.set(Resource::VerifyWork, Limit::Finite(limit));
            let mut budget = Budget::new(&limited);
            let result = run(import_with_budget(
                &Local,
                &mut budget,
                "-0",
                h.options,
                &mut Tape::new(&records),
            ));
            if limit < work {
                assert_eq!(
                    result.err(),
                    Some(CacheError::Fault(Fault::Exhausted(Resource::VerifyWork)))
                );
                assert_eq!(budget.used(Resource::MemoryBytes), 0);
                continue;
            }
            let program = result.unwrap();
            assert_eq!(program.source(), Some("-0"));
            assert_eq!(program.verify_work(), 4);
            assert_eq!(budget.used(Resource::VerifyWork), work);
            let mut stream = export_cache(&program);
            let Some(CacheRecord::Header(current)) = stream.next_record().unwrap() else {
                panic!("missing cache header");
            };
            assert_eq!(current.version, BYTECODE_VERSION);
            let realm = Realm::new(&Local, &limited);
            let Value::Number(value) = run(realm.execute(&program)).unwrap() else {
                panic!("expected a number");
            };
            assert_eq!(value.to_bits(), (-0.0f64).to_bits());
        }
    }
}

/// Script stores are tied to the declaration and immediately preceding
/// closure. An imported back edge cannot replay either prologue step.
#[test]
fn script_function_store() {
    let name = ConstantId(0);
    let src = Register(1);
    let mut h = header("");
    h.layout.registers = 2;
    h.layout.constants = 1;
    h.layout.instructions = 5;
    h.sections.functions = 1;
    let store = Instruction::StoreScriptFunction { name, src };
    let records = [
        CacheRecord::Header(h),
        CacheRecord::Constant(Constant::String(Text { start: 0, len: 0 })),
        CacheRecord::Function(Function {
            kind: FunctionKind::Normal,
            strict: false,
            entry: Target(4),
            registers: 1,
            length: 0,
            name: Some(name),
            source_start: 0,
            source_end: 0,
        }),
        CacheRecord::Instruction(Instruction::Declare {
            name,
            kind: Declaration::GlobalFunction,
        }),
        CacheRecord::Instruction(Instruction::Closure {
            dst: src,
            function: FunctionId(0),
        }),
        CacheRecord::Instruction(store),
        RETURN,
        RETURN,
    ];
    let opts = CompileOptions::default();
    run(import_cache(
        &Local,
        "",
        opts,
        &Policy::default(),
        &mut Tape::new(&records),
    ))
    .unwrap();
    for (offset, op, cause) in [
        (
            3,
            Instruction::Declare {
                name,
                kind: Declaration::Var,
            },
            BytecodeError::ControlFlow,
        ),
        (
            4,
            Instruction::Move { dst: src, src },
            BytecodeError::ControlFlow,
        ),
        (
            5,
            Instruction::StoreScriptFunction {
                name,
                src: Register(0),
            },
            BytecodeError::Operand,
        ),
        (
            5,
            Instruction::StoreScriptFunction {
                name: ConstantId(1),
                src,
            },
            BytecodeError::ControlFlow,
        ),
        (
            6,
            Instruction::Jump { target: Target(1) },
            BytecodeError::ControlFlow,
        ),
        (
            6,
            Instruction::Jump { target: Target(2) },
            BytecodeError::ControlFlow,
        ),
    ] {
        let mut changed = records;
        changed[offset] = CacheRecord::Instruction(op);
        assert_eq!(
            reject("", &changed),
            CacheError::Fault(Fault::Bytecode(cause))
        );
    }
}

/// Catch scope entry belongs to an exception edge. Its declaration group
/// accepts only mutable catch parameters, even on unreachable paths.
#[test]
fn catch_entry() {
    let name = ConstantId(0);
    let dst = Register(0);
    let mut h = header("");
    h.layout.constants = 1;
    h.layout.instructions = 8;
    let target = Target(3);
    let records = [
        CacheRecord::Header(h),
        CacheRecord::Constant(Constant::String(Text { start: 0, len: 0 })),
        CacheRecord::Instruction(Instruction::Handler {
            target,
            dst,
            scopes: 0,
        }),
        CacheRecord::Instruction(Instruction::Throw { src: dst }),
        CacheRecord::Instruction(Instruction::Jump { target: Target(7) }),
        CacheRecord::Instruction(Instruction::EnterCatchScope),
        CacheRecord::Instruction(Instruction::Declare {
            name,
            kind: Declaration::Let,
        }),
        CacheRecord::Instruction(Instruction::Initialize { name, src: dst }),
        CacheRecord::Instruction(Instruction::LeaveScope),
        RETURN,
    ];
    let opts = CompileOptions::default();
    run(import_cache(
        &Local,
        "",
        opts,
        &Policy::default(),
        &mut Tape::new(&records),
    ))
    .unwrap();
    for (offset, op) in [
        (2, Instruction::Return { src: dst }),
        (3, Instruction::Jump { target }),
        (4, Instruction::Move { dst, src: dst }),
        (
            6,
            Instruction::Declare {
                name,
                kind: Declaration::Const,
            },
        ),
        (
            6,
            Instruction::Declare {
                name,
                kind: Declaration::Var,
            },
        ),
        (8, Instruction::Jump { target: Target(1) }),
    ] {
        let mut changed = records;
        changed[offset] = CacheRecord::Instruction(op);
        assert_eq!(
            reject("", &changed),
            CacheError::Fault(Fault::Bytecode(BytecodeError::ControlFlow))
        );
    }
}

/// Cached code and a saved alias both use the executing realm's entropy
/// provider. A guest catch cannot turn a denied request into a Number.
#[test]
fn restore_rebinds_entropy() {
    restore_service_alias(
        include_str!("cache_cases/restore_rebinds_entropy.js"),
        Capability::Random,
        0.5,
        0.5,
    );
}

/// A cached Date.now and a saved alias observe only the new realm's
/// clock. Restore itself must not choose a provider or read time.
#[test]
fn restore_rebinds_clock() {
    restore_service_alias(
        include_str!("cache_cases/restore_rebinds_clock.js"),
        Capability::Clock,
        17.0,
        29.0,
    );
}

fn restore_service_alias(source: &str, capability: Capability, first: f64, second: f64) {
    for policy in [Policy::default(), Policy::permissive()] {
        let options = CompileOptions::default();
        let host = Services::default();
        let compiled = run(compile(&host, source, options, &policy)).unwrap();
        let cached = run(import_cache(
            &Local,
            source,
            options,
            &policy,
            &mut export_cache(&compiled),
        ))
        .unwrap();
        let resume = run(compile(
            &Local,
            include_str!("cache_cases/restore_service_alias.js"),
            options,
            &policy,
        ))
        .unwrap();
        let producer = Realm::new(&host, &policy);
        assert_eq!(
            run(producer.execute(&cached)).unwrap(),
            Value::Number(first)
        );
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut saved = Output::new(encoding);
            let checkpoint = producer.snapshot(&mut saved).unwrap();
            let denied = run(Realm::restore(
                &Local,
                &policy,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap();
            assert!(matches!(
                run(denied.execute(&resume)),
                Err(ExecutionError::Fault(Fault::MissingCapability(actual))) if actual == capability
            ));
            let mut replacement = Services::default();
            replacement.timer.millis = 29;
            let granted = run(Realm::restore(
                &replacement,
                &policy,
                &checkpoint,
                &mut saved.input(),
            ))
            .unwrap();
            assert!(replacement.source.0.lock().unwrap().is_empty());
            assert_eq!(
                run(granted.execute(&resume)).unwrap(),
                Value::Number(second)
            );
            assert_eq!(
                replacement.source.0.lock().unwrap().as_slice(),
                [capability]
            );
        }
        assert_eq!(host.source.0.lock().unwrap().as_slice(), [capability]);
    }
}

/// Caches before the supported range cannot activate a dormant object-scope
/// instruction or claim strict read-site facts. Reject even records after a return.
#[test]
fn name_read_history() {
    let dst = Register(0);
    let name = ConstantId(0);
    let mut info = header("");
    info.layout = Layout {
        registers: 3,
        constants: 1,
        instructions: 2,
    };
    info.sections.text_units = 1;
    for version in 1..OLDEST_BYTECODE_VERSION {
        info.version = version;
        for op in [
            Instruction::EnterWith { object: dst },
            Instruction::LoadName {
                dst,
                name,
                strict: true,
            },
            Instruction::TypeofName {
                dst,
                name,
                strict: true,
            },
            Instruction::GetResolved {
                dst,
                reference: Cursor(0),
                strict: true,
            },
        ] {
            let rows = [
                CacheRecord::Header(info),
                CacheRecord::Unit(u16::from(b'x')),
                CacheRecord::Constant(Constant::String(Text { start: 0, len: 1 })),
                RETURN,
                CacheRecord::Instruction(op),
            ];
            assert_eq!(reject("", &rows), CacheError::Version);
        }
    }
}

/// Computed class keys use strict reads even in a sloppy script. In a
/// strict program the frame already supplies that fact for every read.
#[test]
fn name_read_sites_survive_cache_reuse() {
    let source = include_str!("cache_cases/name_read_sites_survive_cache_reuse.js");
    let policy = Policy::default();
    for (goal, strict) in [
        (Goal::Script, false),
        (Goal::Script, true),
        (Goal::Module, false),
    ] {
        let options = CompileOptions { goal, strict };
        let original = run(compile(&Local, source, options, &policy)).unwrap();
        let imported = run(import_cache(
            &Local,
            source,
            options,
            &policy,
            &mut export_cache(&original),
        ))
        .unwrap();
        for program in [&original, &imported] {
            let mut reads = Vec::new();
            for index in 0..program.layout().instructions {
                match program.instruction(Target(index)).unwrap() {
                    Instruction::LoadName { strict, .. } => reads.push(("read", strict)),
                    Instruction::TypeofName { strict, .. } => reads.push(("typeof", strict)),
                    Instruction::GetResolved { strict, .. } => reads.push(("update", strict)),
                    _ => {}
                }
            }
            let site = goal == Goal::Script && !strict;
            assert_eq!(
                reads,
                [
                    ("read", site),
                    ("typeof", site),
                    ("update", site),
                    ("read", false)
                ]
            );
            if goal == Goal::Script {
                let realm = Realm::new(&Local, &policy);
                assert_eq!(run(realm.execute(program)).unwrap(), Value::Number(9.0));
            }
        }
    }
}
