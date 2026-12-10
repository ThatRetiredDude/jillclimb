//! Resumable built-ins with no JSON service, clock, entropy or VM host.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::future::Future;
use std::io::{Error, ErrorKind};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Poll, Waker};

use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_buffers::{BufferHost, BufferSlot, Buffers};
use jillclimb_builtin_work::{Context, Method, begin, resolve_for, resume};
use jillclimb_bytecode::{
    ImageHost, PatternAccess, PatternHost, PatternSlot, VerificationHost, VerificationSlot,
};
use jillclimb_call::{BuiltinStep, Call, CallStep, WorkStep};
use jillclimb_constructors::{Constructors, is_constructor_with};
use jillclimb_heap::{HeapHost, HeapSlot, ObjectKind};
use jillclimb_intrinsic::{Builtin, Intrinsic, RegExpMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Cancellation, Fault, Host, Policy, Resource};
use jillclimb_programs::{ProgramHost, ProgramSlot, Programs};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_regexp_exec::{MatchAccess, MatchFrame, MatchHost};
use jillclimb_value::{ObjectId, PropertyKey, Value};

macro_rules! storage {
    ($buffer:ident, $request:ident, $element:ty) => {
        type $buffer = Vec<$element>;
        async fn $request(&self, n: usize) -> Result<Self::$buffer, Self::Error> {
            allocate(n)
        }
    };
}

#[derive(Default)]
struct Stores {
    host: Services,
    integers: BigInts<Services>,
    buffers: Buffers<Services>,
    programs: Programs<Services>,
}

impl Stores {
    const fn borrow(&mut self) -> Context<'_, Services> {
        Context {
            host: &self.host,
            integers: &mut self.integers,
            buffers: &mut self.buffers,
            programs: &self.programs,
        }
    }
}

#[derive(Default)]
struct Services {
    matcher: Matcher,
}

impl Host for Services {
    type Error = Error;

    fn cancelled(&self) -> bool {
        false
    }
}

impl BigIntHost for Services {
    storage!(BigIntBuffer, bigint_buffer, u32);
}

impl BufferHost for Services {
    storage!(BufferBytes, buffer_bytes, u8);
    storage!(BufferSlots, buffer_slots, BufferSlot<Vec<u8>>);
}

impl HeapHost for Services {
    storage!(HeapSlots, heap_slots, HeapSlot);
    storage!(StringUnits, string_units, u16);
}

impl ImageHost for Services {
    type Error = Error;
    storage!(BytecodeBuffer, bytecode_buffer, u8);
}

impl VerificationHost for Services {
    type Error = Error;
    storage!(VerificationSlots, verification_slots, VerificationSlot);
}

impl ProgramHost for Services {
    storage!(ProgramBuffer, program_buffer, ProgramSlot<Vec<u8>>);
}

impl PatternAccess for Services {
    type PatternError = Error;
    type Patterns = Patterns;

    fn pattern_provider(&self) -> &Patterns {
        &Patterns
    }
}

impl MatchAccess for Services {
    type MatchError = Error;
    type MatchBuffer = Vec<MatchFrame>;
    type Matches = Matcher;

    fn match_provider(&self) -> &Matcher {
        &self.matcher
    }
}

#[derive(Default)]
struct Matcher {
    denied: bool,
}

impl MatchHost for Matcher {
    type Error = Error;
    type MatchBuffer = Vec<MatchFrame>;

    async fn regexp_match(&self, count: usize) -> Result<Self::MatchBuffer, Error> {
        if self.denied {
            return Err(ErrorKind::PermissionDenied.into());
        }
        allocate(count)
    }
}

struct Objects;

impl Host for Objects {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl HeapHost for Objects {
    storage!(HeapSlots, heap_slots, HeapSlot);
    storage!(StringUnits, string_units, u16);
}

struct CancelSecond(AtomicBool);

impl Cancellation for CancelSecond {
    fn is_cancelled(&self) -> bool {
        self.0.swap(true, Ordering::Relaxed)
    }
}

struct Patterns;

impl PatternHost for Patterns {
    type Error = Error;
    storage!(PatternBuffer, regexp_pattern, PatternSlot);
}

fn allocate<T, E>(count: usize) -> Result<Vec<T>, E>
where
    T: Default,
    E: From<TryReserveError>,
{
    let mut buffer = Vec::new();
    buffer.try_reserve_exact(count)?;
    buffer.resize_with(count, T::default);
    Ok(buffer)
}

fn ready<F>(call: F) -> F::Output
where
    F: Future + Send,
{
    let Poll::Ready(result) = pin!(call).poll(&mut std::task::Context::from_waker(Waker::noop()))
    else {
        panic!("unexpected host suspension");
    };
    result
}

/// Matching resumes a guest conversion using only its storage providers.
/// A denied matcher releases scratch and preserves the provider's typed cause.
#[test]
fn resume_match_without_unrelated_services() {
    let mut stores = Stores::default();
    let mut budget = Budget::new(&Policy::default());
    let h = &stores.host;
    let mut heap = ready(jillclimb_bootstrap::initialize(h, &mut budget)).unwrap();
    ready(heap.reserve(h, &mut budget, 64, 64)).unwrap();
    let source = heap.intern_str(h, &mut budget, "(str)(ing)").unwrap();
    let flags = heap.intern_str(h, &mut budget, "").unwrap();
    let BuiltinStep::Return(Value::Object(regex)) = ready(jillclimb_regexp_instance::create(
        h,
        &mut budget,
        &mut heap,
        source,
        flags,
    ))
    .unwrap() else {
        panic!("expected a regular expression")
    };
    let arg = heap
        .create_object(h, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let symbol = heap.well_known(WellKnownSymbol::ToPrimitive).unwrap();
    let convert = heap.intrinsic(Intrinsic::String).unwrap();
    assert!(
        heap.define(
            h,
            &mut budget,
            arg,
            PropertyKey::Symbol(symbol),
            Descriptor::data(Value::Object(convert)).into()
        )
        .unwrap()
    );
    let call = Call {
        receiver: Value::Object(regex),
        new_target: None,
        args: &[Value::Object(arg)],
    };
    let method = resolve_for(Builtin::RegExp(RegExpMethod::Match), &heap, call.receiver)
        .unwrap()
        .unwrap();
    assert!(
        stores
            .borrow()
            .is_constructor(&mut budget, &heap, convert)
            .unwrap()
    );
    assert!(
        !stores
            .borrow()
            .is_constructor(&mut budget, &heap, regex)
            .unwrap()
    );

    for deny in [true, false] {
        stores.host.matcher.denied = deny;
        let WorkStep::Run(CallStep::Call {
            callee,
            receiver,
            args,
            resume: next,
        }) = ready(begin(stores.borrow(), &mut budget, &mut heap, method, call)).unwrap()
        else {
            panic!("expected subject conversion")
        };
        assert_eq!(callee, convert);
        assert_eq!(receiver, Value::Object(arg));
        let &[Value::String(hint)] = args.as_ref() else {
            panic!("expected one hint")
        };
        assert_eq!(heap.string(hint).unwrap(), b"string".map(u16::from));
        let live = budget.used(Resource::MemoryBytes);
        let outcome = ready(resume(
            stores.borrow(),
            &mut budget,
            &mut heap,
            call,
            &mut [],
            next,
            Ok(Value::String(hint)),
        ));

        if deny {
            assert!(
                matches!(outcome, Err(Fault::Host(error)) if error.kind() == ErrorKind::PermissionDenied)
            );
            assert_eq!(budget.used(Resource::MemoryBytes), live);
            continue;
        }
        let WorkStep::Run(CallStep::Complete(BuiltinStep::Return(Value::Object(matches)))) =
            outcome.unwrap()
        else {
            panic!("expected match array")
        };
        for (index, expected) in [(b'0', "string"), (b'1', "str"), (b'2', "ing")] {
            let descriptor = heap
                .own_units(&stores.host, &mut budget, matches, &[u16::from(index)])
                .unwrap()
                .unwrap();
            let Kind::Data {
                value: Value::String(text),
                ..
            } = descriptor.kind
            else {
                panic!("expected matched string")
            };
            assert_eq!(
                heap.string(text).unwrap(),
                expected.encode_utf16().collect::<Vec<_>>()
            );
        }
    }
}

/// A method owned by the ordinary dispatcher cannot be run on a frame
/// with a scratch window, even when a caller constructs it directly.
#[test]
fn ordinary_method_rejected() {
    let mut stores = Stores::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&stores.host, &mut budget)).unwrap();
    let regex = heap.intrinsic(Intrinsic::RegExpPrototype).unwrap();
    let call = Call {
        receiver: Value::Object(regex),
        new_target: None,
        args: &[],
    };
    let method = RegExpMethod::Compile;
    assert!(
        resolve_for(Builtin::RegExp(method), &heap, call.receiver)
            .unwrap()
            .is_none()
    );
    let live = budget.used(Resource::MemoryBytes);
    assert!(matches!(
        ready(begin(
            stores.borrow(),
            &mut budget,
            &mut heap,
            Method::RegExp(method),
            call
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::MemoryBytes), live);
}

/// The object and code providers have independent types and errors.
/// Each bound target is charged before inspection, even on malformed input.
#[test]
fn constructor_checks_use_independent_providers() {
    let programs = Programs::<Services>::new();
    let view = Constructors::new(&Objects, &programs);
    let check = view.check();
    for settings in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&settings);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Objects, &mut budget)).unwrap();
        let object = heap.intrinsic(Intrinsic::Object).unwrap();
        ready(heap.reserve(&Objects, &mut budget, 2, 0)).unwrap();
        let id = heap
            .create_bound_function(&Objects, &mut budget, object, None, Value::Undefined, &[])
            .unwrap();
        let live = budget.used(Resource::MemoryBytes);
        let fuel = budget.used(Resource::Fuel);

        let original = heap.kind(id).unwrap();
        let ObjectKind::BoundFunction { count, .. } = original else {
            panic!("expected a bound target")
        };
        heap.set_kind(id, ObjectKind::BoundFunction { target: id, count })
            .unwrap();
        let declined = is_constructor_with(&heap, &programs, id, || Err(Fault::Cancelled));
        assert!(matches!(declined, Err(Fault::Cancelled)));
        assert!(matches!(
            check(&mut budget, &heap, id),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(Resource::Fuel), fuel + 1);

        heap.set_kind(id, original).unwrap();
        assert!(check(&mut budget, &heap, id).unwrap());
        assert_eq!(budget.used(Resource::Fuel), fuel + 3);
        let cancel = CancelSecond(AtomicBool::new(false));
        let interrupted = Constructors::new(&cancel, &programs).check()(&mut budget, &heap, id);
        assert!(matches!(interrupted, Err(Fault::Cancelled)));
        assert_eq!(budget.used(Resource::Fuel), fuel + 4);
        assert_eq!(budget.used(Resource::MemoryBytes), live);

        assert_eq!(heap.kind(id).unwrap(), original);
    }
}

/// Absent object and code records must fail a constructor check.
/// Changing a target back to its original kind permits a fresh lookup.
#[test]
fn constructor_checks_require_live_records() {
    let programs = Programs::<Services>::new();
    let view = Constructors::new(&Objects, &programs);
    let check = view.check();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Objects, &mut budget)).unwrap();
    let id = heap.intrinsic(Intrinsic::Object).unwrap();
    let kind = heap.kind(id).unwrap();
    let fuel = budget.used(Resource::Fuel);
    assert!(matches!(
        check(&mut budget, &heap, ObjectId::new(u32::MAX)),
        Err(Fault::InvalidState)
    ));
    heap.set_kind(
        id,
        ObjectKind::Function {
            program: 0,
            function: 0,
            environment: 0,
            home: None,
        },
    )
    .unwrap();
    assert!(matches!(
        check(&mut budget, &heap, id),
        Err(Fault::InvalidState)
    ));
    heap.set_kind(id, kind).unwrap();
    assert!(check(&mut budget, &heap, id).unwrap());
    assert_eq!(budget.used(Resource::Fuel), fuel + 3);
}
