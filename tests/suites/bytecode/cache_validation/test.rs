//! Change one record of a real compiler product at the public cache boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use jillclimb_host::{Local, run};
use jillclimb_interpreter::bytecode::{
    BytecodeError, CallKind, ConstantId, FunctionKind, Instruction, ModuleEntry, Register,
};
use jillclimb_interpreter::{
    CacheError, CacheReader, CacheRecord, CompileOptions, ExecutionError, Fault, Goal, Host,
    ImageHost, Limit, PatternHost, PatternSlot, Policy, Program, Realm, Resource, Value,
    VerificationHost, VerificationSlot, compile, export_cache, import_cache,
};

struct Edited<R> {
    reader: R,
    edit: Option<fn(&mut CacheRecord<'_>) -> bool>,
}

impl<R: CacheReader> CacheReader for Edited<R> {
    type Error = R::Error;

    fn next_record(&mut self) -> Result<Option<CacheRecord<'_>>, Self::Error> {
        let Some(mut record) = self.reader.next_record()? else {
            return Ok(None);
        };
        if let Some(edit) = self.edit
            && edit(&mut record)
        {
            self.edit = None;
        }
        Ok(Some(record))
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Scratch {
    Flow,
    Pattern,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum View {
    Intact,
    Short,
    ShortAndCancel,
}

struct CancelOnRelease {
    scratch: Scratch,
    cancelled: Arc<AtomicBool>,
    view: View,
}

impl CancelOnRelease {
    fn buffer<T>(&self, count: usize, signal: bool) -> Result<Tracked<T>, TryReserveError>
    where
        T: Default,
    {
        Ok(Tracked {
            slots: jillclimb_host::storage(count)?,
            cancelled: Arc::clone(&self.cancelled),
            signal,
            view: self.view,
            admitted: false,
        })
    }
}

impl Host for CancelOnRelease {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
}

impl ImageHost for CancelOnRelease {
    type Error = <Self as Host>::Error;
    type BytecodeBuffer = Tracked<u8>;
    async fn bytecode_buffer(&self, count: usize) -> Result<Self::BytecodeBuffer, Self::Error> {
        self.buffer(count, false)
    }
}

impl VerificationHost for CancelOnRelease {
    type Error = <Self as Host>::Error;
    type VerificationSlots = Tracked<VerificationSlot>;

    async fn verification_slots(
        &self,
        count: usize,
    ) -> Result<Self::VerificationSlots, Self::Error> {
        self.buffer(count, self.scratch == Scratch::Flow)
    }
}

impl PatternHost for CancelOnRelease {
    type Error = <Self as Host>::Error;
    type PatternBuffer = Tracked<PatternSlot>;

    async fn regexp_pattern(&self, count: usize) -> Result<Self::PatternBuffer, Self::Error> {
        self.buffer(count, self.scratch == Scratch::Pattern)
    }
}

struct Tracked<T> {
    slots: Vec<T>,
    cancelled: Arc<AtomicBool>,
    signal: bool,
    view: View,
    admitted: bool,
}

impl<T> AsRef<[T]> for Tracked<T> {
    fn as_ref(&self) -> &[T] {
        &self.slots
    }
}

impl<T> AsMut<[T]> for Tracked<T> {
    fn as_mut(&mut self) -> &mut [T] {
        if self.signal && self.admitted && self.view != View::Intact {
            if self.view == View::ShortAndCancel {
                self.cancelled.store(true, Relaxed);
            }
            let end = self.slots.len() - 1;
            return &mut self.slots[..end];
        }
        self.admitted = true;
        &mut self.slots
    }
}

impl<T> Drop for Tracked<T> {
    fn drop(&mut self) {
        if self.signal {
            self.cancelled.store(true, Relaxed);
        }
    }
}

fn reject(
    program: &Program<Vec<u8>>,
    policy: &Policy,
    expected: BytecodeError,
    edit: fn(&mut CacheRecord<'_>) -> bool,
) {
    let mut input = Edited {
        reader: export_cache(program),
        edit: Some(edit),
    };
    let result = run(import_cache(
        &Local,
        program.source().unwrap(),
        program.options(),
        policy,
        &mut input,
    ));
    assert!(input.edit.is_none(), "missing compiler record");
    let error = result.err().expect("published changed program");
    assert_eq!(error, CacheError::Fault(Fault::Bytecode(expected)));
    let cause = error.source().unwrap().source().unwrap();
    assert_eq!(cause.downcast_ref::<BytecodeError>(), Some(&expected));
}

fn replay(program: &Program<Vec<u8>>, policy: &Policy) -> Program<Vec<u8>> {
    let imported = run(import_cache(
        &Local,
        program.source().unwrap(),
        program.options(),
        policy,
        &mut export_cache(program),
    ))
    .unwrap();
    assert_eq!(program.verify_work(), imported.verify_work());
    {
        let mut before = export_cache(program);
        let mut after = export_cache(&imported);
        while let Some(record) = before.next_record().unwrap() {
            assert_eq!(after.next_record().unwrap(), Some(record));
        }
        assert_eq!(after.next_record().unwrap(), None);
    }
    imported
}

/// A module cannot hoist a method or turn a local export into a detached
/// indirect export. Distinct same-length names keep their own bindings.
#[test]
fn hoisted_function_and_export() {
    let source = "export function base(){return 40} export let tail=2; throw base()+tail";
    let options = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let program = run(compile(&Local, source, options, &policy)).unwrap();
        reject(&program, &policy, BytecodeError::Module, |record| {
            let CacheRecord::Function(body) = record else {
                return false;
            };
            body.kind = FunctionKind::Method;
            true
        });
        reject(&program, &policy, BytecodeError::Module, |record| {
            let CacheRecord::ModuleEntry(ModuleEntry::Export { local, exported }) = *record else {
                return false;
            };
            *record = CacheRecord::ModuleEntry(ModuleEntry::ExportFrom {
                imported: local,
                exported,
            });
            true
        });
        let imported = replay(&program, &policy);
        for code in [&program, &imported] {
            let result = run(Realm::new(&Local, &policy).execute(code));
            assert!(matches!(
                result,
                Err(ExecutionError::Exception(Value::Number(42.0)))
            ));
        }
    }
}

/// Spread, literal and prototype instructions retain their operand checks
/// inside a real iterator loop. A spread call cannot gain a super binding.
#[test]
fn script_operands() {
    let source = r"
        const proto = {points: 40};
        const bump = {['f']: function(n) { return n + 2; }};
        let total = 0;
        for (let item of [{__proto__: proto}]) {
            if (/ok/u.test('ok')) total += bump.f(...[item.points]);
        }
        total;
    ";
    for policy in [Policy::default(), Policy::permissive()] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        reject(&program, &policy, BytecodeError::Operand, |record| {
            let CacheRecord::Instruction(Instruction::CallList { kind, .. }) = record else {
                return false;
            };
            *kind = CallKind::Super;
            true
        });
        reject(&program, &policy, BytecodeError::Operand, |record| {
            let CacheRecord::Instruction(Instruction::RegExp { pattern, .. }) = record else {
                return false;
            };
            *pattern = ConstantId(u32::MAX);
            true
        });
        reject(&program, &policy, BytecodeError::Operand, |record| {
            let CacheRecord::Instruction(Instruction::SetPrototype { value, .. }) = record else {
                return false;
            };
            *value = Register(u32::MAX);
            true
        });
        let imported = replay(&program, &policy);
        for code in [&program, &imported] {
            assert_eq!(
                run(Realm::new(&Local, &policy).execute(code)).unwrap(),
                Value::Number(42.0)
            );
        }
    }
}

/// Instructions and module rows describe operands by index. Neither their
/// diagnostics nor a compatibility error should expose the literal pool.
#[test]
fn diagnostics_do_not_resolve_guest_text() {
    let source = "export let hiddenName = 'hiddenValue'; hiddenName = 42;";
    let policy = Policy::default();
    let options = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    let program = run(compile(&Local, source, options, &policy)).unwrap();
    let mut export = export_cache(&program);
    let mut rows = 0;
    let mut instructions = 0;
    while let Some(record) = export.next_record().unwrap() {
        let text = match record {
            CacheRecord::ModuleEntry(row) => {
                rows += 1;
                format!("{row:?}")
            }
            CacheRecord::Instruction(op) => {
                instructions += 1;
                format!("{op:?}")
            }
            _ => continue,
        };
        assert!(!text.is_empty());
        assert!(!text.contains("hidden"));
    }
    assert!(rows > 0 && instructions > 0);
    assert_eq!(rows, program.sections().module_entries);
    assert_eq!(instructions, program.layout().instructions);
    let changed = source.replace("hiddenValue", "hiddenOther");
    let strict = CompileOptions {
        strict: true,
        ..options
    };
    for (source, options, expected) in [
        (changed.as_str(), options, CacheError::Source),
        (source, strict, CacheError::Options),
    ] {
        let error = run(import_cache(
            &Local,
            source,
            options,
            &policy,
            &mut export_cache(&program),
        ))
        .err()
        .unwrap();
        assert_eq!(error, expected);
        assert!(error.source().is_none());
        assert!(!error.to_string().contains("hidden"));
    }
}

/// Dropping verifier scratch can cancel the host. Both successful and
/// rejected scans must poll before returning and release the entire image.
/// An earlier latched quota failure wins even over that late cancellation.
#[test]
fn cancel_during_scratch_release() {
    let source = "{let x=42; /abc/g; x;}";
    let options = CompileOptions::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let program = run(compile(&Local, source, options, &policy)).unwrap();
        for scratch in [Scratch::Flow, Scratch::Pattern] {
            let edit: fn(&mut CacheRecord<'_>) -> bool = match scratch {
                Scratch::Flow => |record| {
                    // Keep the declaration in scope. A second exit then
                    // underflows the frame depth during the worklist pass.
                    if let CacheRecord::Instruction(Instruction::RegExp { .. }) = record {
                        *record = CacheRecord::Instruction(Instruction::LeaveScope);
                        return true;
                    }
                    false
                },
                Scratch::Pattern => |record| {
                    if let CacheRecord::Unit(unit) = record
                        && *unit == u16::from(b'g')
                    {
                        *unit = u16::from(b'!');
                        return true;
                    }
                    false
                },
            };
            let reason = match scratch {
                Scratch::Flow => BytecodeError::ControlFlow,
                Scratch::Pattern => BytecodeError::Pattern,
            };
            reject(&program, &policy, reason, edit);
            let host = CancelOnRelease {
                scratch,
                cancelled: Arc::default(),
                view: View::Intact,
            };
            for change in [None, Some(edit)] {
                let mut input = Edited {
                    reader: export_cache(&program),
                    edit: change,
                };
                let result = run(import_cache(&host, source, options, &policy, &mut input));
                assert!(input.edit.is_none());
                assert_eq!(result.err(), Some(CacheError::Fault(Fault::Cancelled)));
                assert!(host.cancelled.swap(false, Relaxed));
                assert_eq!(Arc::strong_count(&host.cancelled), 1);
            }
            if scratch == Scratch::Pattern {
                let mut short = policy.clone();
                // A complete import charges one more unit for the header.
                short.set(
                    Resource::VerifyWork,
                    Limit::Finite(source.len() + program.verify_work()),
                );
                let result = run(import_cache(
                    &host,
                    source,
                    options,
                    &short,
                    &mut export_cache(&program),
                ));
                assert_eq!(
                    result.err(),
                    Some(CacheError::Fault(Fault::Exhausted(Resource::VerifyWork)))
                );
                assert!(host.cancelled());
                assert_eq!(Arc::strong_count(&host.cancelled), 1);
            }
        }
        let imported = replay(&program, &policy);
        assert_eq!(
            run(Realm::new(&Local, &policy).execute(&imported)).unwrap(),
            Value::Number(42.0)
        );
    }
}

/// A resized verifier view fails before its destructor can cancel import.
/// Cancellation during the borrow still takes precedence over a short view.
#[test]
fn changing_scratch_before_release() {
    let source = "{let x=42; /abc/g; x;}";
    let options = CompileOptions::default();
    for policy in [Policy::default(), Policy::permissive()] {
        let program = run(compile(&Local, source, options, &policy)).unwrap();
        for scratch in [Scratch::Pattern, Scratch::Flow] {
            for (view, expected) in [
                (View::Short, Fault::Capacity),
                (View::ShortAndCancel, Fault::Cancelled),
            ] {
                let host = CancelOnRelease {
                    scratch,
                    view,
                    cancelled: Arc::default(),
                };
                let result = run(import_cache(
                    &host,
                    source,
                    options,
                    &policy,
                    &mut export_cache(&program),
                ));
                assert_eq!(result.err(), Some(CacheError::Fault(expected)));
                assert!(host.cancelled());
                assert_eq!(Arc::strong_count(&host.cancelled), 1);
            }
        }
        let retried = replay(&program, &policy);
        assert_eq!(
            run(Realm::new(&Local, &policy).execute(&retried)).unwrap(),
            Value::Number(42.0)
        );
    }
}
