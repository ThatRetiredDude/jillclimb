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
use jillclimb_builtin_work::{Context, Reply, Step as WorkStep, begin, resolve_for, resume};
use jillclimb_bytecode::{
    ImageHost, PatternAccess, PatternHost, PatternSlot, VerificationHost, VerificationSlot,
};
use jillclimb_call::{BuiltinStep, Call, CallStep};
use jillclimb_constructors::{Constructors, is_constructor_with};
use jillclimb_heap::{HeapHost, HeapSlot, ObjectKind};
use jillclimb_intrinsic::{Builtin, Intrinsic, IteratorMethod, RegExpMethod, WellKnownSymbol};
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
    let constructors = Constructors::new(&stores.host, &stores.programs);
    assert!(constructors.check()(&mut budget, &heap, convert).unwrap());
    assert!(!constructors.check()(&mut budget, &heap, regex).unwrap());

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
        // A callback cannot add scratch slots to the frame that issued it.
        let mut extra = [Value::Null];
        assert!(matches!(
            ready(resume(
                stores.borrow(),
                &mut budget,
                &mut heap,
                &mut extra,
                Reply::Guest(next, Ok(Value::String(hint))),
            )),
            Err(Fault::InvalidState)
        ));
        assert_eq!(extra, [Value::Null]);
        let outcome = ready(resume(
            stores.borrow(),
            &mut budget,
            &mut heap,
            &mut [],
            Reply::Guest(next, Ok(Value::String(hint))),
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

/// Compile belongs to ordinary dispatch. Match requires a work frame.
#[test]
fn ordinary_method_rejected() {
    let mut budget = Budget::new(&Policy::default());
    let heap = ready(jillclimb_bootstrap::initialize(&Objects, &mut budget)).unwrap();
    let receiver = Value::Object(heap.intrinsic(Intrinsic::RegExpPrototype).unwrap());
    for (method, expected) in [(RegExpMethod::Compile, false), (RegExpMethod::Match, true)] {
        let selected = resolve_for(Builtin::RegExp(method), &heap, receiver).unwrap();
        assert_eq!(selected.is_some(), expected);
    }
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

        // A bound constructor cannot spend another task's last unit.
        let mut policy = settings.clone();
        policy.set(Resource::Fuel, jillclimb_policy::Limit::Finite(1));
        let mut foreign = Budget::new(&policy);
        let result = check(&mut foreign, &heap, id);
        assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
        assert_eq!(foreign.used(Resource::Fuel), 0);
        foreign.check(&Objects).unwrap();

        let original = heap.kind(id).unwrap();
        let ObjectKind::BoundFunction { count, .. } = original else {
            panic!("expected a bound target")
        };
        assert!(matches!(
            heap.replace_kind(
                &Objects,
                &mut budget,
                id,
                ObjectKind::BoundFunction { target: id, count }
            ),
            Err(Fault::InvalidState)
        ));
        let declined = is_constructor_with(&heap, &programs, id, || Err(Fault::Cancelled));
        assert!(matches!(declined, Err(Fault::Cancelled)));
        assert!(matches!(
            check(&mut budget, &heap, ObjectId::new(id.index() + 1)),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(Resource::Fuel), fuel + 1);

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
/// A failed attempt to replace a constructor leaves it usable.
#[test]
fn constructor_checks_require_live_records() {
    let programs = Programs::<Services>::new();
    let view = Constructors::new(&Objects, &programs);
    let check = view.check();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Objects, &mut budget)).unwrap();
    let object = heap.intrinsic(Intrinsic::Object).unwrap();
    let kind = heap.kind(object).unwrap();
    ready(heap.reserve(&Objects, &mut budget, 1, 0)).unwrap();
    let guest = ObjectKind::Function {
        program: 0,
        function: 0,
        environment: 0,
        home: None,
    };
    let id = heap
        .create_object(&Objects, &mut budget, guest, None)
        .unwrap();
    let fuel = budget.used(Resource::Fuel);
    assert!(matches!(
        check(&mut budget, &heap, ObjectId::new(u32::MAX)),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        check(&mut budget, &heap, id),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        heap.replace_kind(&Objects, &mut budget, id, kind),
        Err(Fault::InvalidState)
    ));
    assert!(check(&mut budget, &heap, object).unwrap());
    assert_eq!(budget.used(Resource::Fuel), fuel + 3);
}

/// The native frame can retry a refused scratch request at the exact extent.
#[test]
fn preparation_needs_the_requested_slots() {
    let mut stores = Stores::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&stores.host, &mut budget)).unwrap();
    ready(heap.reserve(&stores.host, &mut budget, 8, 32)).unwrap();
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[Value::Object(
            heap.intrinsic(Intrinsic::ArrayPrototype).unwrap(),
        )],
    };
    let method = resolve_for(
        Builtin::Iterator(IteratorMethod::Concat),
        &heap,
        call.receiver,
    )
    .unwrap()
    .unwrap();
    let WorkStep::Prepare(request) =
        ready(begin(stores.borrow(), &mut budget, &mut heap, method, call)).unwrap()
    else {
        panic!("missing scratch request")
    };
    let slots = request.slots();
    assert!(slots > 0);
    let fuel = budget.used(Resource::Fuel);
    for count in [0, slots - 1, slots + 1] {
        let mut wrong = vec![Value::Null; count];
        assert!(matches!(
            ready(resume(
                stores.borrow(),
                &mut budget,
                &mut heap,
                &mut wrong,
                Reply::Prepared(request),
            )),
            Err(Fault::InvalidState)
        ));
        assert_eq!(wrong, vec![Value::Null; count]);
        assert_eq!(budget.used(Resource::Fuel), fuel);
    }
    let mut registers = vec![Value::Undefined; slots];
    assert!(matches!(
        ready(resume(
            stores.borrow(),
            &mut budget,
            &mut heap,
            &mut registers,
            Reply::Prepared(request),
        )),
        Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(
            Value::Object(_)
        ))))
    ));
}

/// A second call of equal arity cannot change the text after scratch allocation.
#[test]
fn string_preparation_retains_arguments() {
    use jillclimb_frames::{Arguments, Stack};
    use jillclimb_intrinsic::StringMethod;
    use jillclimb_limited_host::Limited;

    let mut stores = Stores::default();
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&stores.host, &mut budget)).unwrap();
    ready(heap.reserve(&stores.host, &mut budget, 8, 32)).unwrap();
    let object = Value::Object(heap.intrinsic(Intrinsic::ObjectPrototype).unwrap());
    let first = [object, Value::Number(97.0), Value::Number(116.0)];
    let second = [object, Value::Number(97.0), Value::Number(114.0)];
    let method = resolve_for(
        Builtin::String(StringMethod::FromCharCode),
        &heap,
        Value::Undefined,
    )
    .unwrap()
    .unwrap();
    let mut stack = Stack::<Limited, ()>::new(&mut budget);
    ready(stack.push(&Limited, (), 0, Arguments::Values(&first))).unwrap();
    let view = stack.top().unwrap();
    let mut start = |args| {
        let call = Call {
            receiver: Value::Undefined,
            new_target: None,
            args,
        };
        let WorkStep::Prepare(request) =
            ready(begin(stores.borrow(), view.budget, &mut heap, method, call)).unwrap()
        else {
            panic!("expected string storage");
        };
        request
    };
    let request = start(view.arguments.values());
    let other = start(&second);
    assert_eq!(request.slots(), other.slots());
    assert!(other.park(view.arguments).is_none());
    let slots = request.slots();
    let request = Reply::Prepared(request.park(view.arguments).unwrap());
    ready(stack.prepare(&Limited, slots)).unwrap();
    let view = stack.top().unwrap();
    let step = ready(resume(
        stores.borrow(),
        view.budget,
        &mut heap,
        view.registers,
        request.in_frame(view.arguments).unwrap(),
    ))
    .unwrap();
    let WorkStep::Run(CallStep::Call { resume: next, .. }) = step else {
        panic!("expected numeric conversion, got {step:?}");
    };
    let reply = Reply::Guest(next.park(view.arguments).unwrap(), Ok(Value::Number(99.0)));
    ready(stack.push(&Limited, (), slots, Arguments::Values(&second))).unwrap();
    let nested = stack.top().unwrap();
    assert!(request.in_frame(nested.arguments).is_none());
    assert!(reply.in_frame(nested.arguments).is_none());
    stack.pop().unwrap();
    let view = stack.top().unwrap();
    let step = ready(resume(
        stores.borrow(),
        view.budget,
        &mut heap,
        view.registers,
        reply.in_frame(view.arguments).unwrap(),
    ))
    .unwrap();
    let WorkStep::Run(CallStep::Complete(BuiltinStep::Return(Value::String(id)))) = step else {
        panic!("expected a string, got {step:?}");
    };
    assert_eq!(heap.string(id).unwrap(), b"cat".map(u16::from));
}
