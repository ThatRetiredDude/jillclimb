#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, Source};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, RegExpMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_regexp_protocol::{Method, Resume, begin, resume};
use jillclimb_regexp_species::check_inert;
use jillclimb_value::{ObjectId, PropertyKey, Value};

// Leave room for arguments and VM frame state in the 256-byte call step.
const _: () = assert!(size_of::<Resume>() <= 144);

struct Realm {
    budget: OwnedBudget,
    heap: OwnedHeap<Local>,
    hook: ObjectId,
}

impl Realm {
    fn new() -> Self {
        Self::with_policy(&Policy::default())
    }

    fn with_policy(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 80, 160)).unwrap();
        let hook = heap.intrinsic(Intrinsic::String).unwrap();
        Self { budget, heap, hook }
    }

    fn object(&mut self) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, None)
            .unwrap()
    }

    fn string(&mut self, text: &str) -> Value {
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, text)
                .unwrap(),
        )
    }

    fn define(&mut self, id: ObjectId, key: PropertyKey, desc: Descriptor) {
        assert!(
            self.heap
                .define(&Local, &mut self.budget, id, key, desc.into())
                .unwrap()
        );
    }

    fn set(&mut self, id: ObjectId, name: &str, value: Value) {
        let key = PropertyKey::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        );
        self.define(id, key, Descriptor::data(value));
    }

    fn access(&mut self, id: ObjectId, name: &str) {
        let key = PropertyKey::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        );
        self.define(
            id,
            key,
            Descriptor {
                configurable: true,
                enumerable: false,
                kind: Kind::Accessor {
                    get: Some(self.hook),
                    set: Some(self.hook),
                },
            },
        );
    }

    fn get(&mut self, id: ObjectId, name: &str) -> Value {
        jillclimb_regexp_instance::read(
            &Local,
            &mut self.budget,
            &self.heap,
            id,
            &name.encode_utf16().collect::<Vec<_>>(),
        )
        .unwrap()
    }

    fn start(&mut self, id: ObjectId, method: RegExpMethod, value: Value) -> CallStep<Resume> {
        let args = [value];
        let call = Call {
            receiver: Value::Object(id),
            args: &args,
            new_target: None,
        };
        dispatch(&mut self.budget, &mut self.heap, method, call).unwrap()
    }

    fn pass(&mut self, after: Resume, value: Value) -> CallStep<Resume> {
        deliver(&mut self.budget, &mut self.heap, after, Ok(value)).unwrap()
    }

    fn checked(&self, step: CallStep<Resume>, id: ObjectId, expected: &[Value]) -> Resume {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, self.hook);
        assert_eq!(receiver, Value::Object(id));
        assert_eq!(args.as_ref().len(), expected.len());
        for (a, b) in args.as_ref().iter().zip(expected) {
            assert!(a.same_value(*b));
        }
        resume
    }

    fn custom(&mut self, modes: &str, subject: Value) -> (ObjectId, ObjectId, Resume) {
        let id = self.object();
        self.set(id, "constructor", Value::Object(id));
        let species = PropertyKey::Symbol(self.heap.well_known(WellKnownSymbol::Species).unwrap());
        self.define(id, species, Descriptor::data(Value::Object(self.hook)));
        let flags = self.string(modes);
        self.set(id, "flags", flags);
        let step = self.start(id, RegExpMethod::MatchAll, subject);
        let CallStep::Forward {
            callee,
            new_target,
            args: Source::Values(args),
            resume,
            ..
        } = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, self.hook);
        assert_eq!(new_target, Some(self.hook));
        assert_eq!(args.as_ref(), [Value::Object(id), flags]);
        let matcher = self.object();
        self.set(matcher, "exec", Value::Object(self.hook));
        (id, matcher, resume)
    }

    fn next(&mut self, iterator: ObjectId) -> CallStep<Resume> {
        self.start(iterator, RegExpMethod::Next, Value::Undefined)
    }
}

fn bounded(policy: &Policy, fuel: usize) -> OwnedBudget {
    let mut limit = policy.clone();
    limit.set(Resource::Fuel, Limit::Finite(fuel));
    Budget::new(&limit)
}

fn dispatch(
    budget: &mut Budget,
    heap: &mut Heap<Local>,
    method: RegExpMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<TryReserveError>> {
    let future = begin(
        &Local,
        budget,
        heap,
        Method::select(method).unwrap(),
        call,
        check_inert,
    );
    assert!(size_of_val(&future) <= 8192);
    ready(future)
}

fn deliver(
    budget: &mut Budget,
    heap: &mut Heap<Local>,
    after: Resume,
    reply: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<TryReserveError>> {
    let future = resume(&Local, budget, heap, after, reply, check_inert);
    assert!(size_of_val(&future) <= 8192);
    ready(future)
}

fn complete(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(outcome) = step else {
        panic!("{step:?}")
    };
    outcome
}

fn object(step: CallStep<Resume>) -> ObjectId {
    let BuiltinStep::Return(Value::Object(id)) = complete(step) else {
        panic!("{step:?}")
    };
    id
}

/// Search resets and restores signed zero with `SameValue`. Only after
/// restoration does it read the result index, without numeric coercion.
#[test]
fn search_setter_order() {
    let mut f = Realm::new();
    let rx = f.object();
    let hit = f.object();
    let input = f.string("subject");
    f.access(rx, "lastIndex");
    f.access(rx, "exec");
    f.access(hit, "index");
    let step = f.start(rx, RegExpMethod::Search, input);
    let previous = f.checked(step, rx, &[]);
    let step = f.pass(previous, Value::Number(-0.0));
    let reset = f.checked(step, rx, &[Value::Number(0.0)]);
    let step = f.pass(reset, Value::Null);
    let getter = f.checked(step, rx, &[]);
    let step = f.pass(getter, Value::Object(f.hook));
    let exec = f.checked(step, rx, &[input]);
    let step = f.pass(exec, Value::Object(hit));
    let current = f.checked(step, rx, &[]);
    let step = f.pass(current, Value::Number(0.0));
    let restore = f.checked(step, rx, &[Value::Number(-0.0)]);
    let step = f.pass(restore, Value::Boolean(false));
    let index = f.checked(step, hit, &[]);
    let result = Value::Object(rx);
    assert_eq!(complete(f.pass(index, result)), BuiltinStep::Return(result));
    for after in [previous, reset, getter, exec, current, restore, index] {
        let thrown = Value::Object(hit);
        let step = deliver(&mut f.budget, &mut f.heap, after, Err(thrown)).unwrap();
        assert_eq!(complete(step), BuiltinStep::Throw(thrown));
        let mut limit = bounded(&Policy::permissive(), 0);
        let denied = deliver(&mut limit, &mut f.heap, after, Err(thrown));
        assert!(matches!(denied, Err(Fault::Exhausted(Resource::Fuel))));
    }
}

/// A matching previous object is never coerced. Null is still followed
/// by an index restoration. A throwing or invalid exec bypasses it.
#[test]
fn search_abrupt_or_miss() {
    let mut f = Realm::new();
    let rx = f.object();
    let input = f.string("subject");
    let saved = Value::Object(rx);
    f.set(rx, "exec", Value::Object(f.hook));
    f.set(rx, "lastIndex", saved);
    let step = f.start(rx, RegExpMethod::Search, input);
    let after = f.checked(step, rx, &[input]);
    assert!(f.get(rx, "lastIndex").same_value(Value::Number(0.0)));
    f.set(rx, "lastIndex", Value::Number(13.0));
    let step = deliver(&mut f.budget, &mut f.heap, after, Err(saved)).unwrap();
    assert_eq!(complete(step), BuiltinStep::Throw(saved));
    assert_eq!(f.get(rx, "lastIndex"), Value::Number(13.0));
    let step = f.pass(after, Value::Boolean(false));
    assert_eq!(complete(step), BuiltinStep::Error(ErrorKind::Type));
    assert_eq!(f.get(rx, "lastIndex"), Value::Number(13.0));
    let step = f.pass(after, Value::Null);
    assert_eq!(complete(step), BuiltinStep::Return(Value::Number(-1.0)));
    assert_eq!(f.get(rx, "lastIndex"), saved);
}

/// Species may return an ordinary object. Its lastIndex setter must see
/// the source's current value as a length only after construction.
#[test]
fn copy_then_global_iteration() {
    let mut f = Realm::new();
    let input = f.string("🐛s");
    let (source, matcher, construct) = f.custom("xvg?", input);
    f.access(source, "lastIndex");
    f.access(matcher, "lastIndex");
    let step = f.pass(construct, Value::Object(matcher));
    let get = f.checked(step, source, &[]);
    let step = f.pass(get, Value::Number(3.9));
    let set = f.checked(step, matcher, &[Value::Number(3.0)]);
    let iterator = object(f.pass(set, Value::Null));
    let hit = f.object();
    f.access(hit, "0");
    let empty = f.string("");
    let step = f.next(iterator);
    let exec = f.checked(step, matcher, &[input]);
    let step = f.pass(exec, Value::Object(hit));
    let whole = f.checked(step, hit, &[]);
    let step = f.pass(whole, empty);
    let get = f.checked(step, matcher, &[]);
    let step = f.pass(get, Value::Number(-1.0));
    let set = f.checked(step, matcher, &[Value::Number(2.0)]);
    let result = object(f.pass(set, Value::Undefined));
    assert_eq!(f.get(result, "value"), Value::Object(hit));
    assert_eq!(f.get(result, "done"), Value::Boolean(false));
    f.access(matcher, "exec");
    let step = f.next(iterator);
    let lookup = f.checked(step, matcher, &[]);
    let step = f.pass(lookup, Value::Object(f.hook));
    let exec = f.checked(step, matcher, &[input]);
    let result = object(f.pass(exec, Value::Null));
    assert_eq!(f.get(result, "done"), Value::Boolean(true));
    let result = object(f.next(iterator));
    assert_eq!(f.get(result, "done"), Value::Boolean(true));
}

/// A non-global iterator returns its exact result without reading "0".
/// A failed exec has no completion effect and the iterator can be retried.
#[test]
fn one_unexamined_hit() {
    let mut f = Realm::new();
    let input = Value::Number(903_431.25);
    let (source, matcher, construct) = f.custom("u", input);
    f.set(source, "lastIndex", Value::Number(f64::INFINITY));
    let iterator = object(f.pass(construct, Value::Object(matcher)));
    assert_eq!(
        f.get(matcher, "lastIndex"),
        Value::Number(9_007_199_254_740_991.0)
    );
    let hit = f.object();
    f.access(hit, "0");
    let text = f.string("903431.25");
    let step = f.next(iterator);
    let after = f.checked(step, matcher, &[text]);
    assert_eq!(
        complete(f.pass(after, Value::Undefined)),
        BuiltinStep::Error(ErrorKind::Type)
    );
    let step = f.next(iterator);
    let after = f.checked(step, matcher, &[text]);
    let result = object(f.pass(after, Value::Object(hit)));
    assert_eq!(f.get(result, "done"), Value::Boolean(false));
    assert_eq!(f.get(result, "value"), Value::Object(hit));
    let result = object(f.next(iterator));
    assert_eq!(f.get(result, "done"), Value::Boolean(true));
    assert_eq!(f.get(result, "value"), Value::Undefined);
}

/// If an inner next call finishes a global iterator, the older step
/// must leave it done when yielding or advancing an empty match.
#[test]
fn reentrant_completion() {
    let mut f = Realm::new();
    let input = f.string("🐛");
    for empty in [false, true] {
        let (_, matcher, construct) = f.custom("gu", input);
        let it = object(f.pass(construct, Value::Object(matcher)));
        let hit = f.object();
        f.access(hit, "0");
        let step = f.next(it);
        let exec = f.checked(step, matcher, &[input]);
        let step = f.pass(exec, Value::Object(hit));
        let whole = f.checked(step, hit, &[]);
        let step = f.next(it);
        let inner = f.checked(step, matcher, &[input]);
        let done = object(f.pass(inner, Value::Null));
        assert_eq!(f.get(done, "done"), Value::Boolean(true));
        let value = if empty {
            f.string("")
        } else {
            Value::Number(486_109.0)
        };
        let result = object(f.pass(whole, value));
        assert_eq!(f.get(result, "done"), Value::Boolean(false));
        assert_eq!(f.get(result, "value"), Value::Object(hit));
        assert_eq!(
            f.get(matcher, "lastIndex"),
            Value::Number(if empty { 2.0 } else { 0.0 })
        );
        let final_result = object(f.next(it));
        assert_eq!(f.get(final_result, "done"), Value::Boolean(true));
        assert!(
            f.heap
                .find(&Local, &mut f.budget, &b"486109".map(u16::from))
                .unwrap()
                .is_none()
        );
    }
}

/// On the last unit of fuel, both the output and the copied or
/// advanced index must be published together. One unit short rolls back.
#[test]
fn staged_guest_index() {
    for advance in [false, true] {
        let mut needed = 0;
        for offset in [None, Some(1), Some(0)] {
            let mut policy = Policy::permissive();
            if let Some(offset) = offset {
                policy.set(Resource::Fuel, Limit::Finite(needed - offset));
            }
            let mut f = Realm::with_policy(&policy);
            let input = Value::Number(654_723.0);
            let (source, matcher, construct) = f.custom("g", input);
            let original = Value::Number(-0.0);
            f.set(source, "lastIndex", Value::Number(4.9));
            f.set(matcher, "lastIndex", original);
            let (after, value, expected) = if advance {
                let it = object(f.pass(construct, Value::Object(matcher)));
                let hit = f.object();
                let empty = f.string("");
                f.set(hit, "0", empty);
                let text = f.string("654723");
                let step = f.next(it);
                let after = f.checked(step, matcher, &[text]);
                f.set(matcher, "lastIndex", original);
                (after, Value::Object(hit), 1.0)
            } else {
                (construct, Value::Object(matcher), 4.0)
            };
            let count = f.heap.slot_count().unwrap();
            let step = deliver(&mut f.budget, &mut f.heap, after, Ok(value));
            if offset.is_none() {
                needed = f.budget.used(Resource::Fuel);
            }
            // An exhausted payer stays stopped. Inspect the surviving slot read-only.
            let index = jillclimb_regexp_instance::read(
                &Local,
                &mut Budget::new(&Policy::permissive()),
                &f.heap,
                matcher,
                &"lastIndex".encode_utf16().collect::<Vec<_>>(),
            )
            .unwrap();
            if offset == Some(1) {
                assert!(matches!(step, Err(Fault::Exhausted(Resource::Fuel))));
                assert_eq!(f.heap.slot_count().unwrap(), count);
                assert!(index.same_value(original));
            } else {
                object(step.unwrap());
                assert_eq!(index, Value::Number(expected));
            }
        }
    }
}

/// Native search, matcher construction and iteration all pass through
/// the same call protocol on a small stack without invoking a callback.
#[test]
fn native_dispatch_stack() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let mut f = Realm::new();
            let Value::String(pattern) = f.string("(?<item>.)") else {
                panic!()
            };
            let Value::String(flags) = f.string("ugd") else {
                panic!()
            };
            let BuiltinStep::Return(Value::Object(id)) = ready(jillclimb_regexp_instance::create(
                &Local,
                &mut f.budget,
                &mut f.heap,
                pattern,
                flags,
            ))
            .unwrap() else {
                panic!()
            };
            let input = f.string("🐛");
            let step = f.start(id, RegExpMethod::Search, input);
            assert_eq!(complete(step), BuiltinStep::Return(Value::Number(0.0)));
            let iterator = object(f.start(id, RegExpMethod::MatchAll, input));
            for done in [false, true, true] {
                let result = object(f.next(iterator));
                assert_eq!(f.get(result, "done"), Value::Boolean(done));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Non-constructible and unrelated methods reject before subject conversion.
/// A genuine search must convert the subject before reading lastIndex.
#[test]
fn dispatch_and_conversion_order() {
    fn setup(policy: &Policy) -> (Realm, ObjectId, ObjectId) {
        let mut f = Realm::with_policy(policy);
        let receiver = f.object();
        let subject = f.object();
        f.set(subject, "toString", Value::Object(f.hook));
        f.access(receiver, "lastIndex");
        (f, receiver, subject)
    }
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut f, receiver, subject) = setup(&policy);
        let setup_fuel = f.budget.used(Resource::Fuel);
        let args = [Value::Object(subject)];
        let call = Call {
            receiver: Value::Object(receiver),
            new_target: None,
            args: &args,
        };
        let slots = f.heap.slot_count().unwrap();
        for method in [
            RegExpMethod::Search,
            RegExpMethod::MatchAll,
            RegExpMethod::Next,
        ] {
            let step = dispatch(
                &mut f.budget,
                &mut f.heap,
                method,
                Call {
                    new_target: Some(f.hook),
                    ..call
                },
            )
            .unwrap();
            assert_eq!(complete(step), BuiltinStep::Error(ErrorKind::Type));
        }
        assert!(Method::select(RegExpMethod::Test).is_none());
        assert_eq!(f.heap.slot_count().unwrap(), slots);

        let before = f.budget.used(Resource::Fuel);
        let step = f.start(receiver, RegExpMethod::Search, args[0]);
        let convert = f.checked(step, subject, &[]);
        let needed = f.budget.used(Resource::Fuel) - before;
        assert!(needed > 1);
        let thrown = Value::Object(receiver);
        let step = deliver(&mut f.budget, &mut f.heap, convert, Err(thrown)).unwrap();
        assert_eq!(complete(step), BuiltinStep::Throw(thrown));

        // A conversion must charge its own heap's payer, even on a throw.
        for amount in 0..=needed {
            let mut limit = policy.clone();
            limit.set(Resource::Fuel, Limit::Finite(setup_fuel + amount));
            let (mut limited, target, input) = setup(&limit);
            let result = dispatch(
                &mut limited.budget,
                &mut limited.heap,
                RegExpMethod::Search,
                Call {
                    receiver: Value::Object(target),
                    new_target: None,
                    args: &[Value::Object(input)],
                },
            );
            let stopped = if amount == needed {
                let pending = limited.checked(result.unwrap(), input, &[]);
                deliver(
                    &mut limited.budget,
                    &mut limited.heap,
                    pending,
                    Err(Value::Object(target)),
                )
            } else {
                result
            };
            assert!(
                matches!(stopped, Err(Fault::Exhausted(Resource::Fuel))),
                "{amount}: {stopped:?}"
            );
            assert_eq!(limited.heap.slot_count().unwrap(), slots);
        }

        let step = f.start(receiver, RegExpMethod::Search, args[0]);
        let convert = f.checked(step, subject, &[]);
        let text = f.string("subject");
        let step = f.pass(convert, text);
        let previous = f.checked(step, receiver, &[]);
        let step = deliver(&mut f.budget, &mut f.heap, previous, Err(thrown)).unwrap();
        assert_eq!(complete(step), BuiltinStep::Throw(thrown));
    }
}

/// A completed [[Construct]] must carry an object. A malformed reply or
/// fuel loss cannot read the source index or overwrite the matcher's index.
#[test]
fn species_reply_precedes_index_copy() {
    let prior = Value::Number(-0.0);
    let setup = |policy: &Policy| {
        let mut f = Realm::with_policy(policy);
        let input = f.string("🐛s");
        let (source, matcher, after) = f.custom("gu", input);
        f.access(source, "lastIndex");
        f.set(matcher, "lastIndex", prior);
        (f, input, source, matcher, after)
    };
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut f, input, source, matcher, after) = setup(&policy);
        let initial = f.budget.used(Resource::Fuel);
        let slots = f.heap.slot_count().unwrap();
        for reply in [Value::Null, Value::Undefined, Value::Number(4.0)] {
            assert!(matches!(
                deliver(&mut f.budget, &mut f.heap, after, Ok(reply)),
                Err(Fault::InvalidState)
            ));
            let step = deliver(&mut f.budget, &mut f.heap, after, Err(reply)).unwrap();
            assert_eq!(complete(step), BuiltinStep::Throw(reply));
            assert_eq!(f.heap.slot_count().unwrap(), slots);
            assert!(f.get(matcher, "lastIndex").same_value(prior));
        }

        let value = Value::Object(matcher);
        let before = f.budget.used(Resource::Fuel);
        let step = f.pass(after, value);
        let getter = f.checked(step, source, &[]);
        let needed = f.budget.used(Resource::Fuel) - before;
        assert!(needed > 1);
        // Every allowance must fund the heap issuing its own suspended getter.
        for allowed in 0..=needed {
            let mut limit = policy.clone();
            limit.set(Resource::Fuel, Limit::Finite(initial + allowed));
            let (mut trial, _, src, dst, ctor) = setup(&limit);
            let step = deliver(
                &mut trial.budget,
                &mut trial.heap,
                ctor,
                Ok(Value::Object(dst)),
            );
            let stopped = if allowed == needed {
                let pending = trial.checked(step.unwrap(), src, &[]);
                deliver(
                    &mut trial.budget,
                    &mut trial.heap,
                    pending,
                    Ok(Value::Number(8.0)),
                )
            } else {
                step
            };
            assert!(
                matches!(stopped, Err(Fault::Exhausted(Resource::Fuel))),
                "{allowed}: {stopped:?}"
            );
            assert_eq!(trial.heap.slot_count().unwrap(), slots);
            let index = jillclimb_regexp_instance::read(
                &Local,
                &mut Budget::new(&Policy::permissive()),
                &trial.heap,
                dst,
                &b"lastIndex".map(u16::from),
            )
            .unwrap();
            assert!(index.same_value(prior));
        }
        let it = object(f.pass(getter, Value::Number(0.9)));
        assert!(f.get(matcher, "lastIndex").same_value(Value::Number(0.0)));
        let hit = f.object();
        let empty = f.string("");
        f.set(hit, "0", empty);
        let step = f.next(it);
        let exec = f.checked(step, matcher, &[input]);
        let result = object(f.pass(exec, Value::Object(hit)));
        assert_eq!(f.get(result, "done"), Value::Boolean(false));
        assert_eq!(f.get(result, "value"), Value::Object(hit));
        assert_eq!(f.get(matcher, "lastIndex"), Value::Number(2.0));
    }
}

/// A changed iterator record between guest calls cannot authorize a yield
/// or empty-match advancement. Rejected edits leave the original retry usable.
#[test]
fn suspended_iterator_rechecks_its_record() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut f = Realm::with_policy(&policy);
        let input = f.string("🦊");
        let empty = f.string("");
        let (_, matcher, after) = f.custom("gu", input);
        let iterator = object(f.pass(after, Value::Object(matcher)));
        let hit = f.object();
        f.access(hit, "0");
        f.access(matcher, "lastIndex");
        let mut peer = Realm::with_policy(&policy);
        assert_eq!(peer.string("🦊"), input);
        assert_eq!(peer.string(""), empty);
        peer.custom("gu", input);
        peer.string("lastIndex");
        assert_eq!(peer.object(), iterator);
        peer.set(matcher, "lastIndex", Value::Number(0.0));
        assert_eq!(peer.object(), hit);
        let slots = peer.heap.slot_count().unwrap();
        let mut step = f.next(iterator);
        for (receiver, args, reply) in [
            (matcher, &[input][..], Value::Object(hit)),
            (hit, &[], empty),
            (matcher, &[], Value::Number(-0.0)),
        ] {
            let pending = f.checked(step, receiver, args);
            assert!(matches!(
                f.heap
                    .replace_kind(&Local, &mut f.budget, iterator, ObjectKind::Ordinary),
                Err(Fault::InvalidState)
            ));
            assert!(matches!(
                deliver(&mut peer.budget, &mut peer.heap, pending, Ok(reply)),
                Err(Fault::InvalidState)
            ));
            assert_eq!(peer.heap.slot_count().unwrap(), slots);
            assert!(matches!(
                peer.heap.kind(iterator).unwrap(),
                ObjectKind::Ordinary
            ));
            step = f.pass(pending, reply);
        }
        let write = f.checked(step, matcher, &[Value::Number(2.0)]);
        let result = object(f.pass(write, Value::Undefined));
        assert_eq!(f.get(result, "value"), Value::Object(hit));
        assert_eq!(f.get(result, "done"), Value::Boolean(false));
        let step = f.next(iterator);
        let exec = f.checked(step, matcher, &[input]);
        let end = object(f.pass(exec, Value::Null));
        assert_eq!(f.get(end, "done"), Value::Boolean(true));
    }
}

/// An exec return cannot complete a live peer iterator with identical captures.
#[test]
fn peer_exec() {
    let pair = || {
        let mut f = Realm::new();
        let input = f.string("x");
        let (_, matcher, after) = f.custom("g", input);
        let iterator = object(f.pass(after, Value::Object(matcher)));
        let step = f.next(iterator);
        let pending = f.checked(step, matcher, &[input]);
        (f, iterator, pending)
    };
    let (mut a, id, resume) = pair();
    let (mut b, other, own) = pair();
    assert_eq!(id, other);
    for reply in [Ok(Value::Null), Err(Value::Null)] {
        let spent = b.budget.used(Resource::Fuel);
        let result = deliver(&mut b.budget, &mut b.heap, resume, reply);
        assert!(matches!(
            b.heap.kind(id).unwrap(),
            ObjectKind::RegExpStringIterator { done: false, .. }
        ));
        assert!(matches!(result, Err(Fault::InvalidState)));
        assert_eq!(b.budget.used(Resource::Fuel), spent);
    }
    for (f, pending) in [(&mut a, resume), (&mut b, own)] {
        let end = object(f.pass(pending, Value::Null));
        assert_eq!(f.get(end, "done"), Value::Boolean(true));
    }
}
