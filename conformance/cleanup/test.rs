//! Independent public API probes for cancellation from host scratch destructors.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;
use std::collections::TryReserveError;
use std::rc::Rc;

use host::{Local, run};
use jillclimb::{
    CodeHost, CompileError, CompileOptions, EnvironmentHost, EnvironmentSlot, ExecutionError,
    Fault, Frame, FrameHost, HeapHost, HeapSlot, Host, JsonHost, JsonRecord, LowerFrame, LowerHost,
    Node, ParseFrame, ParseHost, PatternHost, PatternSlot, Policy, Realm, Runtime, Value, compile,
    parse,
};

macro_rules! storage {
    ($name:ident, $entry:ty, $method:ident) => {
        type $name = Scratch<$entry>;
        async fn $method(&self, count: usize) -> Result<Self::$name, Self::Error> {
            let cancel = (self.target == stringify!($method)).then(|| Rc::clone(&self.cancelled));
            Ok(Scratch {
                slots: host::storage(count)?,
                cancel,
            })
        }
    };
}

struct Trigger {
    target: &'static str,
    cancelled: Rc<Cell<bool>>,
}

impl Trigger {
    fn new(target: &'static str) -> Self {
        Self {
            target,
            cancelled: Rc::new(Cell::new(false)),
        }
    }
}

impl Host for Trigger {
    type Error = TryReserveError;
    fn cancelled(&self) -> bool {
        self.cancelled.get()
    }
}

impl ParseHost for Trigger {
    storage!(ParseNodes, Node, parse_nodes);
    storage!(ParseFrames, ParseFrame, parse_frames);
}

impl PatternHost for Trigger {
    storage!(PatternBuffer, PatternSlot, regexp_pattern);
}

impl jillclimb::MatchHost for Trigger {
    storage!(MatchBuffer, jillclimb::MatchFrame, regexp_match);
}

impl LowerHost for Trigger {
    storage!(LowerFrames, LowerFrame, lower_frames);
}

impl jillclimb::DynamicHost for Trigger {
    storage!(SourceBuffer, u8, source_buffer);
}

impl CodeHost for Trigger {
    storage!(BytecodeBuffer, u8, bytecode_buffer);
    storage!(
        VerificationSlots,
        jillclimb::VerificationSlot,
        verification_slots
    );
}

impl HeapHost for Trigger {
    storage!(HeapSlots, HeapSlot, heap_slots);
    storage!(StringUnits, u16, string_units);
}

impl jillclimb::BufferHost for Trigger {
    storage!(BufferBytes, u8, buffer_bytes);
    storage!(
        BufferSlots,
        jillclimb::BufferSlot<Self::BufferBytes>,
        buffer_slots
    );
}

impl jillclimb::BigIntHost for Trigger {
    storage!(BigIntBuffer, u32, bigint_buffer);
}

impl jillclimb::CollectionHost for Trigger {
    storage!(
        CollectionBuffer,
        jillclimb::CollectionSlot,
        collection_buffer
    );
}

impl EnvironmentHost for Trigger {
    storage!(EnvironmentBuffer, EnvironmentSlot, environment_buffer);
}

impl JsonHost for Trigger {
    storage!(JsonBuffer, JsonRecord, json_buffer);
}

impl jillclimb::JobHost for Trigger {
    storage!(JobBuffer, jillclimb::JobSlot, job_buffer);
}
impl jillclimb::ProgramHost for Trigger {
    storage!(
        ProgramBuffer,
        jillclimb::ProgramSlot<Self::BytecodeBuffer>,
        program_buffer
    );
}
impl<C> FrameHost<C> for Trigger
where
    C: Copy,
{
    storage!(Registers, Value, registers);
    storage!(Frames, Frame<C>, frames);
}

impl jillclimb::ExtensionHost for Trigger {}

impl<C: Copy> jillclimb::SuspensionHost<C> for Trigger {
    storage!(Suspensions, jillclimb::SuspensionSlot<C, Self::Registers>, suspensions);
}

impl Runtime for Trigger {
    type Lock<T> = Cell<Option<T>>;
}

struct Scratch<T> {
    slots: Vec<T>,
    cancel: Option<Rc<Cell<bool>>>,
}

impl<T> AsRef<[T]> for Scratch<T> {
    fn as_ref(&self) -> &[T] {
        &self.slots
    }
}

impl<T> AsMut<[T]> for Scratch<T> {
    fn as_mut(&mut self) -> &mut [T] {
        &mut self.slots
    }
}

impl<T> Drop for Scratch<T> {
    fn drop(&mut self) {
        if let Some(flag) = self.cancel.as_ref() {
            flag.set(true);
        }
    }
}

/// Terminal cancellation must survive scratch cleanup in both public entry
/// points, including malformed source and exceptional completion.
#[test]
fn cancellation_from_scratch_drop() {
    let options = CompileOptions::default();
    let mut misses = Vec::new();
    for policy in [Policy::default(), Policy::permissive()] {
        for (source, target) in [
            ("1;      ", "parse_frames"),
            ("1;      ", "parse_nodes"),
            ("1;      ", "lower_frames"),
            ("(-1     ", "parse_frames"),
            ("(-1     ", "parse_nodes"),
            ("/(/;    ", "regexp_pattern"),
        ] {
            let host = Trigger::new(target);
            let result = run(compile(&host, source, options, &policy));
            assert!(host.cancelled(), "{source:?} {target} did not drop");
            if !matches!(result, Err(CompileError::Fault(Fault::Cancelled))) {
                misses.push(format!(
                    "compile {source:?} {target} {:?}",
                    result.as_ref().err()
                ));
            }
            if source.starts_with(['(', '/']) {
                let host = Trigger::new(target);
                let result = run(parse(&host, source, options, &policy));
                assert!(host.cancelled(), "{source:?} {target} did not drop");
                if !matches!(result, Err(CompileError::Fault(Fault::Cancelled))) {
                    misses.push(format!(
                        "parse {source:?} {target} {:?}",
                        result.as_ref().err()
                    ));
                }
            }
        }
        for source in ["1;", "throw 1;"] {
            let compile_future = compile(&Local, source, options, &policy);
            eprintln!("Local compile future size {}", size_of_val(&compile_future));
            let program = run(compile_future).unwrap();
            let realm = Realm::new(&Local, &policy);
            eprintln!(
                "Local execute future size {}",
                size_of_val(&realm.execute(&program))
            );
            let host = Trigger::new("registers");
            let realm = Realm::new(&host, &policy);
            let result = run(realm.execute(&program));
            assert!(host.cancelled());
            if !matches!(result, Err(ExecutionError::Fault(Fault::Cancelled))) {
                misses.push(format!("execute {source:?} registers {result:?}"));
            }
        }
    }
    assert!(misses.is_empty(), "{misses:#?}");
}
