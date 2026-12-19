//! Retry writes through changing host views of real compiler products.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use jillclimb::bytecode::{
    Builder, BytecodeError, Constant, ConstantId, Forward, FunctionId, Instruction, Layout,
    ModuleEntryId, Register, Target, Text,
};
use jillclimb::{
    Budget, CacheReader, CompileOptions, Fault, Goal, Host, ImageHost, PatternHost, PatternSlot,
    Policy, Program, Realm, Resource, Value, VerificationHost, VerificationSlot, compile,
    export_cache,
};
use jillclimb_host::{Local, run, storage};

struct Changing<'a>(&'a AtomicUsize);

impl Changing<'_> {
    fn retry<T>(&self, mut write: impl FnMut() -> Result<T, Fault<TryReserveError>>) -> T {
        // The backing has one extra byte. Both the shortened and the enlarged
        // view must fail even if the requested record would fit.
        for hidden in [2, 0] {
            self.0.store(hidden, Relaxed);
            assert_eq!(write().err(), Some(Fault::Capacity));
        }
        self.0.store(1, Relaxed);
        write().unwrap()
    }
}

impl Host for Changing<'_> {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl PatternHost for Changing<'_> {
    type Error = <Self as Host>::Error;
    type PatternBuffer = Vec<PatternSlot>;

    async fn regexp_pattern(&self, count: usize) -> Result<Self::PatternBuffer, Self::Error> {
        storage(count)
    }
}

impl<'a> ImageHost for Changing<'a> {
    type Error = <Self as Host>::Error;
    type BytecodeBuffer = View<'a>;
    async fn bytecode_buffer(&self, count: usize) -> Result<View<'a>, Self::Error> {
        Ok(View {
            bytes: storage(count.checked_add(1).unwrap())?,
            hidden: self.0,
        })
    }
}

impl VerificationHost for Changing<'_> {
    type Error = <Self as Host>::Error;
    type VerificationSlots = Vec<VerificationSlot>;

    async fn verification_slots(
        &self,
        count: usize,
    ) -> Result<Self::VerificationSlots, Self::Error> {
        storage(count)
    }
}

struct View<'a> {
    bytes: Vec<u8>,
    hidden: &'a AtomicUsize,
}

impl AsRef<[u8]> for View<'_> {
    fn as_ref(&self) -> &[u8] {
        &self.bytes[..self.bytes.len() - 1]
    }
}

impl AsMut<[u8]> for View<'_> {
    fn as_mut(&mut self) -> &mut [u8] {
        let end = self.bytes.len() - self.hidden.load(Relaxed);
        &mut self.bytes[..end]
    }
}

fn copy_records(p: &Program<Vec<u8>>, host: &Changing<'_>, b: &mut Builder<Changing<'_>>) {
    let sections = p.sections();
    let layout = p.layout();
    assert!(sections.text_units > 0 && sections.functions > 0 && layout.constants > 0);
    assert_eq!(
        sections.module_entries > 0,
        p.options().goal == Goal::Module
    );
    let text = Text {
        start: 0,
        len: sections.text_units,
    };
    for unit in p.text(text).unwrap() {
        host.retry(|| b.unit(unit));
    }
    for i in 0..layout.constants {
        let id = ConstantId(i);
        let value = p.constant(id).unwrap();
        assert_eq!(host.retry(|| b.constant(value)), id);
    }
    for i in 0..sections.functions {
        let id = FunctionId(i);
        let value = p.function(id).unwrap();
        assert_eq!(host.retry(|| b.function(value)), id);
    }
    for i in 0..sections.module_entries {
        let id = ModuleEntryId(i);
        let value = p.module_entry(id).unwrap();
        assert_eq!(host.retry(|| b.module_entry(value)), id);
    }
    for i in 0..layout.instructions {
        let pc = Target(i);
        let instruction = p.instruction(pc).unwrap();
        assert_eq!(host.retry(|| b.emit(instruction)), pc);
    }
}

/// A failed write must preserve the cursor and previous records. After all
/// retries the executable must match fresh compilation in each source goal.
#[test]
fn every_record_rechecks_the_image() {
    let script = include_str!("writes_cases/every_record_rechecks_the_image.js");
    let module = include_str!("writes_cases/every_record_rechecks_the_image_2.js");
    let host = Changing(&AtomicUsize::new(1));
    for policy in [Policy::default(), Policy::permissive()] {
        for (source, goal, want) in [
            (script, Goal::Script, Value::Number(42.0)),
            (module, Goal::Module, Value::Undefined),
        ] {
            let options = CompileOptions {
                goal,
                strict: false,
            };
            let original = run(compile(&Local, source, options, &policy)).unwrap();
            let mut budget = Budget::new(&policy);
            {
                let (mut b, mut memory) = run(Builder::with_sections(
                    &host,
                    &mut budget,
                    source,
                    options.into(),
                    original.layout(),
                    original.sections(),
                ))
                .unwrap();
                copy_records(&original, &host, &mut b);
                let rebuilt = run(b.finish(&host, &mut memory))
                    .unwrap()
                    .into_top_level()
                    .unwrap();
                assert_eq!(rebuilt.verify_work(), original.verify_work());
                let mut expected = export_cache(&original);
                let mut actual = export_cache(&rebuilt);
                while let Some(record) = expected.next_record().unwrap() {
                    assert_eq!(actual.next_record().unwrap(), Some(record));
                }
                assert_eq!(actual.next_record().unwrap(), None);
                assert_eq!(
                    run(Realm::new(&Local, &policy).execute(&original)).unwrap(),
                    want
                );
                assert_eq!(
                    run(Realm::new(&Local, &policy).execute(&rebuilt)).unwrap(),
                    want
                );
            }
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}

/// Invalid views never expose a limb destination to its writer or issue a
/// patch. A failed resolution consumes the handle and prevents publication.
#[test]
fn pending_writes_recheck_the_image() {
    let host = Changing(&AtomicUsize::new(1));
    let layout = Layout {
        registers: 1,
        constants: 1,
        instructions: 3,
    };
    for policy in [Policy::default(), Policy::permissive()] {
        for hidden in [2, 0, 1] {
            let mut budget = Budget::new(&policy);
            {
                let (mut b, mut memory) = run(Builder::with_text(
                    &host,
                    &mut budget,
                    include_str!("writes_cases/pending_writes_recheck_the_image_source.raw.js"),
                    CompileOptions::default().into(),
                    layout,
                    4,
                ))
                .unwrap();
                let mut writes = 0;
                let limbs = host.retry(|| {
                    b.limbs(&host, &mut memory, 2, |bytes, _| {
                        writes += 1;
                        assert_eq!(bytes, [0; 8]);
                        bytes[..4].copy_from_slice(&17u32.to_le_bytes());
                        Ok(1)
                    })
                });
                assert_eq!(writes, 1);
                assert_eq!(memory.used(Resource::CompileWork), 6);
                let constant = b.constant(Constant::BigInt(limbs)).unwrap();
                let (entry, patched) = b.writer(|mut writer| {
                    let patch = host.retry(|| writer.forward(Forward::Jump));
                    assert_eq!(patch.target(), Target(0));
                    let reg = Register(0);
                    let entry = writer
                        .emit(Instruction::LoadConstant { dst: reg, constant })
                        .unwrap();
                    writer.emit(Instruction::Return { src: reg }).unwrap();
                    host.0.store(hidden, Relaxed);
                    (entry, writer.patch(patch, entry))
                });
                host.0.store(1, Relaxed);
                let result = run(b.finish(&host, &mut memory));
                if hidden == 1 {
                    patched.unwrap();
                    let p = result.unwrap().into_top_level().unwrap();
                    assert_eq!(
                        p.instruction(Target(0)),
                        Some(Instruction::Jump { target: entry })
                    );
                    assert_eq!(p.limbs(limbs).unwrap(), [17].map(u32::to_le_bytes));
                    assert!(matches!(
                        run(Realm::new(&Local, &policy).execute(&p)).unwrap(),
                        Value::BigInt(_)
                    ));
                } else {
                    assert_eq!(patched, Err(Fault::Capacity));
                    assert_eq!(
                        result.err(),
                        Some(Fault::Bytecode(BytecodeError::Incomplete))
                    );
                }
            }
            assert_eq!(budget.used(Resource::MemoryBytes), 0);
        }
    }
}
