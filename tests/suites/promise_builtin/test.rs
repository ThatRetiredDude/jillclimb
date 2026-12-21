#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use jillclimb_bootstrap::initialize;
use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, PromiseMethod};
use jillclimb_jobs::{
    Callback, Callbacks, Function, Import, Job, JobHost, JobSlot, OwnedJobs, Promise, Reactions,
    Settlement,
};
use jillclimb_policy::{Budget, Capability, Fault, Host, OwnedBudget, Policy, Resource};
use jillclimb_promise_aggregate::{Collector, settle};
use jillclimb_promise_builtin::{Arguments, NextJob, Resume, Step, call, invoke, resume};
use jillclimb_promise_elements::{Element, Kind as Collection};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, RealmId, Value};

struct Instance {
    budget: OwnedBudget,
    heap: OwnedHeap<Local>,
    jobs: OwnedJobs<Local>,
    ctor: ObjectId,
}

impl Instance {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let heap = ready(initialize(&Local, &mut budget)).unwrap();
        let ctor = heap.intrinsic(Intrinsic::Promise).unwrap();
        Self {
            budget,
            heap,
            jobs: OwnedJobs::new(),
            ctor,
        }
    }

    /// Model an unrelated heap with the same slot number and a different
    /// payload. A live promise can no longer be overwritten for this fixture.
    fn conflicting(source: ObjectId, kind: ObjectKind) -> Self {
        let mut other = Self::new();
        let first = other.heap.slot_count().unwrap();
        assert!(source.index() >= first);
        for index in first..=source.index() {
            ready(other.heap.reserve(&Local, &mut other.budget, 1, 0)).unwrap();
            other
                .heap
                .create_object(
                    &Local,
                    &mut other.budget,
                    if index == source.index() {
                        kind
                    } else {
                        ObjectKind::Ordinary
                    },
                    None,
                )
                .unwrap();
        }
        other
    }

    fn start(&mut self, method: PromiseMethod, receiver: Value, args: &[Value]) -> Step {
        let input = Call {
            receiver,
            new_target: None,
            args,
        };
        ready(call(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &mut self.jobs,
            method,
            input,
            builtin_constructor,
        ))
        .unwrap()
    }

    fn invoke(&mut self, object: ObjectId, args: &[Value]) -> Step {
        let function = self.heap.suspend_getter(object).unwrap();
        let input = Call {
            receiver: Value::Undefined,
            new_target: None,
            args,
        };
        ready(invoke(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &mut self.jobs,
            function,
            input,
            builtin_constructor,
        ))
        .unwrap()
    }

    fn resume(&mut self, next: Resume, result: Result<Value, Value>) -> Step {
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &mut self.jobs,
            next,
            result,
            builtin_constructor,
        ))
        .unwrap()
    }

    fn next(&mut self) -> Option<Step> {
        let job = NextJob::select(&mut self.jobs).unwrap()?;
        Some(ready(job.start(&Local, &mut self.budget, &mut self.heap)).unwrap())
    }

    fn result(&self, id: ObjectId) -> Option<Settlement> {
        let ObjectKind::Promise(p) = self.heap.kind(id).unwrap() else {
            panic!("promise missing")
        };
        p.result()
    }

    fn own(&mut self, id: ObjectId, name: &str) -> Descriptor {
        let units: Vec<_> = name.encode_utf16().collect();
        let key = self
            .heap
            .find(&Local, &mut self.budget, &units)
            .unwrap()
            .unwrap();
        self.heap
            .own(&Local, &mut self.budget, id, PropertyKey::String(key))
            .unwrap()
            .unwrap()
    }

    fn deferred(&mut self) -> [ObjectId; 3] {
        let step = self.start(PromiseMethod::WithResolvers, Value::Object(self.ctor), &[]);
        self.read_capability(returned_object(step))
    }

    fn read_capability(&mut self, record: ObjectId) -> [ObjectId; 3] {
        ["promise", "resolve", "reject"].map(|key| {
            let descriptor = self.own(record, key);
            assert!(descriptor.enumerable && descriptor.configurable);
            let Kind::Data {
                value: Value::Object(id),
                writable: true,
            } = descriptor.kind
            else {
                panic!("missing data property")
            };
            id
        })
    }

    fn attach(&mut self, id: ObjectId, args: &[Value]) -> ObjectId {
        let step = self.start(PromiseMethod::Then, Value::Object(id), args);
        let Step::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("species getter not called")
        };
        assert_eq!(
            self.heap.kind(callee).unwrap(),
            ObjectKind::Builtin(Builtin::Promise(PromiseMethod::Species))
        );
        assert_eq!(receiver, Value::Object(self.ctor));
        assert!(args.as_ref().is_empty());
        let Step::Complete(BuiltinStep::Return(value)) =
            self.start(PromiseMethod::Species, receiver, &[])
        else {
            panic!("getter did not return")
        };
        returned_object(self.resume(resume, Ok(value)))
    }

    fn thenable(&mut self, get: ObjectId) -> ObjectId {
        ready(self.heap.reserve(&Local, &mut self.budget, 3, 4)).unwrap();
        let object = self
            .heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, None)
            .unwrap();
        let key = self
            .heap
            .intern_str(&Local, &mut self.budget, "then")
            .unwrap();
        let d = Descriptor {
            configurable: true,
            enumerable: true,
            kind: Kind::Accessor {
                get: Some(get),
                set: None,
            },
        };
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    object,
                    PropertyKey::String(key),
                    d.into()
                )
                .unwrap()
        );
        object
    }
}

struct CancelAt(Arc<AtomicUsize>);

impl Host for CancelAt {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.0.load(Relaxed) == 0
    }
}

struct View<T>(Vec<T>, Arc<AtomicUsize>);

impl<T> AsRef<[T]> for View<T> {
    fn as_ref(&self) -> &[T] {
        &self.0
    }
}

impl<T> AsMut<[T]> for View<T> {
    fn as_mut(&mut self) -> &mut [T] {
        let _ = self.1.fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1));
        &mut self.0
    }
}

impl HeapHost for CancelAt {
    type HeapSlots = View<HeapSlot>;
    type StringUnits = View<u16>;

    async fn heap_slots(&self, n: usize) -> Result<Self::HeapSlots, Self::Error> {
        Ok(View(Local.heap_slots(n).await?, Arc::clone(&self.0)))
    }

    async fn string_units(&self, n: usize) -> Result<Self::StringUnits, Self::Error> {
        Ok(View(Local.string_units(n).await?, Arc::clone(&self.0)))
    }
}

impl JobHost for CancelAt {
    type RequestOwner = jillclimb_heap::RequestOwner;
    type JobBuffer = View<JobSlot>;

    fn request_arenas() -> &'static jillclimb_jobs::RequestArenas {
        static ARENAS: jillclimb_jobs::RequestArenas = jillclimb_jobs::RequestArenas::new();
        &ARENAS
    }

    async fn job_buffer(&self, n: usize) -> Result<Self::JobBuffer, Self::Error> {
        Ok(View(Local.job_buffer(n).await?, Arc::clone(&self.0)))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Transition {
    Settle,
    Register,
    Claim,
    Adopt,
    Dequeue,
}

#[derive(Clone, Copy)]
enum Issuance {
    Construct,
    Forward,
    Record,
}

fn builtin_constructor<H>(
    _: &mut Budget,
    heap: &Heap<H>,
    id: ObjectId,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    Ok(matches!(heap.kind(id)?,ObjectKind::Builtin(method) if method.is_constructor()))
}

fn interrupted(policy: &Policy, op: Transition, view: usize) -> usize {
    let host = CancelAt(Arc::new(AtomicUsize::new(usize::MAX)));
    let mut budget = Budget::new(policy);
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let mut queue = OwnedJobs::new();
    ready(queue.reserve(&host, &mut budget)).unwrap();
    ready(heap.reserve(&host, &mut budget, 20, 20)).unwrap();
    let id = heap
        .create_promise(
            &host,
            &mut budget,
            jillclimb_heap::FreshPromise::Pending,
            None,
        )
        .unwrap();
    let pair = Promise::new(id).1;
    let handler = heap.intrinsic(Intrinsic::Promise).unwrap();
    let target = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let then = heap.intern_str(&host, &mut budget, "then").unwrap();
    let mut descriptor = Descriptor::data(Value::Object(handler));
    if op == Transition::Claim {
        descriptor.kind = Kind::Accessor {
            get: Some(handler),
            set: None,
        };
    }
    assert!(
        heap.define(
            &host,
            &mut budget,
            target,
            PropertyKey::String(then),
            descriptor.into()
        )
        .unwrap()
    );
    let resolve = heap
        .create_object(
            &host,
            &mut budget,
            ObjectKind::PromiseFunction(Function::Resolve(pair)),
            None,
        )
        .unwrap();
    let function = heap.suspend_getter(resolve).unwrap();
    if op == Transition::Settle {
        heap.batch()
            .commit_reaction(
                &host,
                &mut budget,
                &mut queue,
                id,
                Reactions::Then {
                    fulfilled: Some(handler),
                    rejected: None,
                    capability: Callbacks {
                        resolve: handler,
                        reject: handler,
                    },
                },
                RealmId::PRIMARY,
            )
            .unwrap();
    } else if op == Transition::Dequeue {
        heap.adopt_promise(
            &host,
            &mut budget,
            &mut queue,
            pair,
            target,
            Callback {
                function: handler,
                realm: RealmId::PRIMARY,
            },
        )
        .unwrap();
    }
    let ObjectKind::Promise(source) = heap.kind(id).unwrap() else {
        panic!("expected a live promise")
    };
    let count = heap.slot_count().unwrap();
    let head = queue.peek().unwrap();
    let jobs = budget.used(Resource::Jobs);
    let arg = if op == Transition::Settle {
        Value::Null
    } else {
        Value::Object(target)
    };
    let input = Call {
        receiver: Value::Object(id),
        new_target: None,
        args: &[arg],
    };
    host.0.store(view, Relaxed);
    let result = match op {
        Transition::Dequeue => NextJob::select(&mut queue)
            .and_then(|job| ready(job.unwrap().start(&host, &mut budget, &mut heap))),
        Transition::Register => ready(call(
            &host,
            &mut budget,
            &mut heap,
            &mut queue,
            PromiseMethod::Then,
            input,
            builtin_constructor,
        )),
        Transition::Settle | Transition::Claim | Transition::Adopt => ready(invoke(
            &host,
            &mut budget,
            &mut heap,
            &mut queue,
            function,
            input,
            builtin_constructor,
        )),
    };
    if view == usize::MAX {
        result.unwrap();
        assert_ne!(heap.kind(id).unwrap(), ObjectKind::Promise(source));
    } else {
        assert!(matches!(result, Err(Fault::Cancelled)));
        assert_eq!(heap.kind(id).unwrap(), ObjectKind::Promise(source));
        assert_eq!(heap.slot_count().unwrap(), count);
        assert_eq!(queue.peek().unwrap(), head);
        assert_eq!(budget.used(Resource::Jobs), jobs);
    }
    view - host.0.load(Relaxed)
}

fn issue(policy: &Policy, op: Issuance, cutoff: usize) -> usize {
    let host = CancelAt(Arc::new(AtomicUsize::new(usize::MAX)));
    let mut budget = Budget::new(policy);
    let mut heap = ready(initialize(&host, &mut budget)).unwrap();
    let mut jobs = OwnedJobs::new();
    ready(heap.reserve(&host, &mut budget, 32, 32)).unwrap();
    let ctor = heap.intrinsic(Intrinsic::Promise).unwrap();
    let alternate = heap.intrinsic(Intrinsic::Array).unwrap();
    let (method, receiver, new_target) = match op {
        Issuance::Construct => (PromiseMethod::Constructor, ctor, Some(ctor)),
        Issuance::Forward => (PromiseMethod::WithResolvers, alternate, None),
        Issuance::Record => (PromiseMethod::WithResolvers, ctor, None),
    };
    let input = Call {
        receiver: Value::Object(receiver),
        new_target,
        args: &[Value::Object(alternate)],
    };
    let count = heap.slot_count().unwrap();
    let bytes = budget.used(Resource::MemoryBytes);
    host.0.store(cutoff, Relaxed);
    let result = ready(call(
        &host,
        &mut budget,
        &mut heap,
        &mut jobs,
        method,
        input,
        builtin_constructor,
    ));
    let visited = cutoff - host.0.load(Relaxed);
    if cutoff == usize::MAX {
        assert!(heap.slot_count().unwrap() > count);
        match op {
            Issuance::Construct => {
                let Step::Call { callee, args, .. } = result.unwrap() else {
                    panic!("expected executor call")
                };
                assert_eq!(callee, alternate);
                let [Value::Object(yes), Value::Object(no)] = args.as_ref() else {
                    panic!("missing callbacks")
                };
                assert_ne!(yes, no);
                assert!(matches!(
                    heap.kind(*yes).unwrap(),
                    ObjectKind::PromiseFunction(Function::Resolve(_))
                ));
                assert!(matches!(
                    heap.kind(*no).unwrap(),
                    ObjectKind::PromiseFunction(Function::Reject(_))
                ));
            }
            Issuance::Forward => assert!(
                matches!(result.unwrap(), Step::Forward { callee, new_target:Some(target), .. } if callee==alternate && target==alternate)
            ),
            Issuance::Record => {
                let record = returned_object(result.unwrap());
                assert!(matches!(heap.kind(record).unwrap(), ObjectKind::Ordinary));
            }
        }
    } else {
        assert!(matches!(result, Err(Fault::Cancelled)));
        assert_eq!(heap.slot_count().unwrap(), count);
    }
    assert!(jobs.peek().unwrap().is_none());
    assert_eq!(budget.used(Resource::Jobs), 0);

    assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    visited
}

fn register_indexed<H>(
    group: &mut Collector,
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
) -> Result<Callbacks, Fault<H::Error>>
where
    H: HeapHost,
{
    ready(group.register(host, budget, heap))
}

fn returned_object(step: Step) -> ObjectId {
    let Step::Complete(BuiltinStep::Return(Value::Object(id))) = step else {
        panic!("unexpected {step:?}")
    };
    id
}

fn undefined(step: Step) {
    assert!(matches!(
        step,
        Step::Complete(BuiltinStep::Return(Value::Undefined))
    ));
}

/// Promise.resolve preserves a branded promise when constructors agree.
/// Promise.reject keeps the original value, including another promise.
#[test]
fn static_methods_observe_identity() {
    let mut i = Instance::new();
    let ctor = Value::Object(i.ctor);
    let a = returned_object(i.start(PromiseMethod::Resolve, ctor, &[Value::Number(4.0)]));
    assert_eq!(i.result(a), Some(Settlement::Fulfilled(Value::Number(4.0))));
    assert_eq!(
        returned_object(i.start(PromiseMethod::Resolve, ctor, &[Value::Object(a)])),
        a
    );
    let b = returned_object(i.start(PromiseMethod::Reject, ctor, &[Value::Object(a)]));
    assert_ne!(a, b);
    assert_eq!(i.result(b), Some(Settlement::Rejected(Value::Object(a))));
    assert!(matches!(
        i.start(PromiseMethod::Constructor, ctor, &[]),
        Step::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
    assert!(matches!(
        i.start(PromiseMethod::Then, ctor, &[]),
        Step::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
    assert!(i.next().is_none());
}

/// Resolving functions are anonymous, non-constructible and single use.
/// Self-resolution creates a `TypeError` and rejects the original promise.
#[test]
fn self_resolution_and_metadata() {
    let mut i = Instance::new();
    let [p, resolve, reject] = i.deferred();
    for function in [resolve, reject] {
        let name = i.own(function, "name");
        assert!(name.configurable && !name.enumerable);
        let Kind::Data {
            value: Value::String(s),
            writable: false,
        } = name.kind
        else {
            panic!("invalid name")
        };
        assert!(i.heap.string(s).unwrap().is_empty());
        let length = i.own(function, "length");
        assert!(matches!(
            length.kind,
            Kind::Data {
                value: Value::Number(1.0),
                writable: false
            }
        ));
    }
    undefined(i.invoke(resolve, &[Value::Object(p)]));
    let Some(Settlement::Rejected(Value::Object(error))) = i.result(p) else {
        panic!("expected error object")
    };
    assert_eq!(
        i.heap.prototype(error).unwrap(),
        Some(i.heap.intrinsic(Intrinsic::TypeErrorPrototype).unwrap())
    );
    undefined(i.invoke(reject, &[Value::Null]));
    assert_eq!(
        i.result(p),
        Some(Settlement::Rejected(Value::Object(error)))
    );
}

/// The executor runs with undefined receiver and two functions. A throw
/// rejects only if neither function has consumed the pair.
#[test]
fn executor_throw_before_and_after_resolution() {
    let mut i = Instance::new();
    for resolve_first in [false, true] {
        let input = Call {
            receiver: Value::Undefined,
            new_target: Some(i.ctor),
            args: &[Value::Object(i.ctor)],
        };
        let step = ready(call(
            &Local,
            &mut i.budget,
            &mut i.heap,
            &mut i.jobs,
            PromiseMethod::Constructor,
            input,
            builtin_constructor,
        ))
        .unwrap();
        let Step::Call {
            callee,
            receiver,
            args: Arguments::Two([Value::Object(resolve), Value::Object(_)]),
            resume,
        } = step
        else {
            panic!("missing executor call")
        };
        assert_eq!(callee, i.ctor);
        assert_eq!(receiver, Value::Undefined);
        if resolve_first {
            undefined(i.invoke(resolve, &[Value::Boolean(true)]));
        }
        let p = returned_object(i.resume(resume, Err(Value::Number(3.0))));
        let expected = if resolve_first {
            Settlement::Fulfilled(Value::Boolean(true))
        } else {
            Settlement::Rejected(Value::Number(3.0))
        };
        assert_eq!(i.result(p), Some(expected));
    }
}

/// The getter hands control to a guest after claiming the resolving round.
/// Refuse another queue before that claim and again before resuming.
#[test]
fn resolver_checks_its_queue_before_handoff() {
    let mut i = Instance::new();
    let [p, resolve, _] = i.deferred();
    let object = i.thenable(i.ctor);
    let mut peer = Budget::new(&Policy::default());
    let mut jobs = OwnedJobs::new();
    ready(jobs.reserve(&Local, &mut peer)).unwrap();
    let before = i.heap.kind(p).unwrap();
    let fuel = i.budget.used(Resource::Fuel);
    let function = i.heap.suspend_getter(resolve).unwrap();
    let input = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[Value::Object(object)],
    };
    let result = ready(invoke(
        &Local,
        &mut i.budget,
        &mut i.heap,
        &mut jobs,
        function,
        input,
        builtin_constructor,
    ));
    assert_eq!(i.heap.kind(p).unwrap(), before);
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(i.budget.used(Resource::Fuel), fuel);

    let Step::Call { resume: next, .. } = i.invoke(resolve, &[Value::Object(object)]) else {
        panic!("getter skipped")
    };
    let fuel = i.budget.used(Resource::Fuel);
    let result = ready(resume(
        &Local,
        &mut i.budget,
        &mut i.heap,
        &mut jobs,
        next,
        Err(Value::Null),
        builtin_constructor,
    ));
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(i.budget.used(Resource::Fuel), fuel);
    undefined(i.resume(next, Err(Value::Null)));
    assert_eq!(i.result(p), Some(Settlement::Rejected(Value::Null)));
}

/// A then getter can register a reaction and attempt another resolution.
/// Its throw rejects both the original and the pass-through child.
#[test]
fn getter_sees_already_claimed_pair() {
    let mut i = Instance::new();
    let [p, resolve, reject] = i.deferred();
    let object = i.thenable(i.ctor);
    let step = i.invoke(resolve, &[Value::Object(object)]);
    let Step::Call {
        receiver,
        args,
        resume,
        ..
    } = step
    else {
        panic!("getter skipped")
    };
    assert_eq!(receiver, Value::Object(object));
    assert!(args.as_ref().is_empty());
    undefined(i.invoke(reject, &[Value::Number(1.0)]));
    let child = i.attach(p, &[Value::Null, Value::Boolean(false)]);
    assert!(i.next().is_none());
    undefined(i.resume(resume, Err(Value::Number(2.0))));
    let expected = Some(Settlement::Rejected(Value::Number(2.0)));
    assert_eq!(i.result(p), expected);
    let Step::Call {
        callee,
        args,
        receiver,
        ..
    } = i.next().unwrap()
    else {
        panic!("missing reaction")
    };
    assert_eq!(receiver, Value::Undefined);
    undefined(i.invoke(callee, args.as_ref()));
    assert_eq!(i.result(child), expected);
    assert!(i.next().is_none());
}

/// The getter is synchronous but its then callback is a distinct job. A
/// late throw cannot defeat the fresh pair. Handler throws reject a child.
#[test]
fn thenable_assimilation_and_chaining() {
    let mut i = Instance::new();
    let [p, resolve, reject] = i.deferred();
    let child = i.attach(p, &[Value::Object(i.ctor)]);
    let object = i.thenable(i.ctor);
    let Step::Call { resume, .. } = i.invoke(resolve, &[Value::Object(object)]) else {
        panic!("missing getter")
    };
    undefined(i.resume(resume, Ok(Value::Object(i.ctor))));
    undefined(i.invoke(reject, &[Value::Null]));
    assert!(i.result(p).is_none());
    let Step::Call {
        callee,
        receiver,
        args: Arguments::Two([Value::Object(fresh), _]),
        resume,
    } = i.next().unwrap()
    else {
        panic!("missing then callback")
    };
    assert_eq!(callee, i.ctor);
    assert_eq!(receiver, Value::Object(object));
    assert_ne!(fresh, resolve);
    undefined(i.invoke(fresh, &[Value::Number(7.0)]));
    undefined(i.resume(resume, Err(Value::Number(8.0))));
    assert_eq!(i.result(p), Some(Settlement::Fulfilled(Value::Number(7.0))));
    let Step::Call {
        callee,
        receiver,
        args,
        resume,
    } = i.next().unwrap()
    else {
        panic!("missing handler")
    };
    assert_eq!(callee, i.ctor);
    assert_eq!(receiver, Value::Undefined);
    assert_eq!(args.as_ref(), &[Value::Number(7.0)]);
    let Step::Call { callee, args, .. } = i.resume(resume, Err(Value::Number(9.0))) else {
        panic!("missing child rejection")
    };
    undefined(i.invoke(callee, args.as_ref()));
    assert_eq!(
        i.result(child),
        Some(Settlement::Rejected(Value::Number(9.0)))
    );
    assert!(i.next().is_none());
    assert_eq!(i.budget.used(Resource::Jobs), 0);
}

/// Two heaps may issue the same callbacks at identical numeric slots.
/// A suspended collector cannot close or extend the other group.
#[test]
fn collector_belongs_to_its_heap() {
    let (mut a, mut b) = (Instance::new(), Instance::new());
    let make = |i: &mut Instance| {
        let [_, resolve, reject] = i.deferred();
        let mut group =
            Collector::new(&mut i.heap, Collection::All, Callbacks { resolve, reject }).unwrap();
        let id = register_indexed(&mut group, &Local, &mut i.budget, &mut i.heap)
            .unwrap()
            .resolve;
        (group, id)
    };
    let (mut mine, id) = make(&mut a);
    let (theirs, peer) = make(&mut b);
    assert_eq!(id, peer);
    let slots = b.heap.slot_count().unwrap();
    let fuel = b.budget.used(Resource::Fuel);
    let memory = b.budget.used(Resource::MemoryBytes);
    let record = b.heap.kind(peer).unwrap();
    // Settlement belongs to the original callback even with a valid peer payer.
    let callee = a.heap.suspend_getter(id).unwrap();
    assert!(matches!(
        ready(settle(
            &Local,
            &mut b.budget,
            &mut b.heap,
            callee,
            Value::Null
        )),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        ready(mine.finish(&Local, &mut b.budget, &mut b.heap)),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        register_indexed(&mut mine, &Local, &mut b.budget, &mut b.heap),
        Err(Fault::InvalidState)
    ));
    // A batch from another heap cannot publish an already prepared capture.
    let step = a
        .heap
        .capture_element(callee, Value::Null)
        .unwrap()
        .unwrap();
    assert_eq!(
        b.heap.batch().commit_element(&Local, &mut b.budget, step),
        Err(Fault::InvalidState)
    );
    assert_eq!(b.heap.kind(peer).unwrap(), record);
    assert_eq!(b.heap.slot_count().unwrap(), slots);
    assert_eq!(b.budget.used(Resource::Fuel), fuel);
    assert_eq!(b.budget.used(Resource::MemoryBytes), memory);
    for (group, instance) in [(mine, &mut a), (theirs, &mut b)] {
        undefined(instance.invoke(id, &[Value::Null]));
        assert!(
            ready(group.finish(&Local, &mut instance.budget, &mut instance.heap))
                .unwrap()
                .is_some()
        );
    }
}

/// Each rejection handler keeps its primary. Invalid transitions roll
/// back staged objects and leave the original callbacks ready to settle.
#[test]
fn settled_callbacks_keep_their_original_element() {
    let mut i = Instance::new();
    let [_, resolve, reject] = i.deferred();
    let mut collector = Collector::new(
        &mut i.heap,
        Collection::AllSettled,
        Callbacks { resolve, reject },
    )
    .unwrap();
    let [first, last] = [(); 2]
        .map(|()| register_indexed(&mut collector, &Local, &mut i.budget, &mut i.heap).unwrap());
    let redirect = i.heap.kind(last.reject).unwrap();
    assert_eq!(
        i.heap
            .replace_kind(&Local, &mut i.budget, first.reject, redirect),
        Err(Fault::InvalidState)
    );
    // A fresh alias could otherwise consume the real element's result.
    let slots = i.heap.slot_count().unwrap();
    let head = i.heap.kind(first.resolve).unwrap();
    // Another meter cannot win the first settlement or exhaust this iterator.
    let mut peer = Budget::new(&Policy::default());
    let callee = i.heap.suspend_getter(first.resolve).unwrap();
    let input = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[Value::Null],
    };
    assert!(matches!(
        ready(invoke(
            &Local,
            &mut peer,
            &mut i.heap,
            &mut i.jobs,
            callee,
            input,
            builtin_constructor
        )),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        ready(settle(&Local, &mut peer, &mut i.heap, callee, Value::Null)),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        ready(collector.finish(&Local, &mut peer, &mut i.heap)),
        Err(Fault::InvalidState)
    ));
    let (close, _) = i
        .heap
        .close_elements(callee, Collection::AllSettled, resolve)
        .unwrap();
    assert_eq!(
        i.heap.batch().commit_element(&Local, &mut peer, close),
        Err(Fault::InvalidState)
    );
    assert_eq!(peer.used(Resource::Fuel), 0);
    assert_eq!(i.heap.kind(first.resolve).unwrap(), head);
    for kind in [head, redirect] {
        let mut batch = i.heap.batch();
        assert_eq!(
            batch.create_object(&Local, &mut i.budget, kind, None),
            Err(Fault::InvalidState)
        );
        let shell = batch
            .create_object(&Local, &mut i.budget, ObjectKind::Ordinary, None)
            .unwrap();
        assert_eq!(
            batch.replace_kind(&Local, &mut i.budget, shell, kind),
            Err(Fault::InvalidState)
        );
        drop(batch);
        assert_eq!(i.heap.slot_count().unwrap(), slots);
        assert_eq!(i.heap.kind(first.resolve).unwrap(), head);
    }
    // A new handler cannot join a group of another kind or redirect it.
    ready(i.heap.reserve(&Local, &mut i.budget, 9, 10)).unwrap();
    let callbacks = Callbacks { resolve, reject };
    for (kind, group) in [
        (Collection::All, callbacks),
        (
            Collection::AllSettled,
            Callbacks {
                resolve: reject,
                reject: resolve,
            },
        ),
    ] {
        assert!(matches!(
            i.heap
                .batch()
                .commit_handlers(&Local, &mut i.budget, Some(first.resolve), group, kind),
            Err(Fault::InvalidState)
        ));
        assert_eq!(i.heap.slot_count().unwrap(), slots);
        assert_eq!(i.heap.kind(first.resolve).unwrap(), head);
    }
    let capture = i
        .heap
        .capture_element(callee, Value::Null)
        .unwrap()
        .unwrap();
    let (close, _) = i
        .heap
        .close_elements(callee, Collection::AllSettled, resolve)
        .unwrap();
    let tail = i.heap.suspend_getter(last.resolve).unwrap();
    assert!(matches!(
        i.heap.close_elements(tail, Collection::AllSettled, resolve),
        Err(Fault::InvalidState)
    ));
    // Both previews predate the competing rejection. Neither can publish.
    undefined(i.invoke(first.reject, &[Value::Null]));
    let slots = i.heap.slot_count().unwrap();
    for step in [capture, close] {
        let mut batch = i.heap.batch();
        batch
            .create_object(&Local, &mut i.budget, ObjectKind::Ordinary, None)
            .unwrap();
        assert_eq!(
            batch.commit_element(&Local, &mut i.budget, step),
            Err(Fault::InvalidState)
        );
        assert_eq!(i.heap.slot_count().unwrap(), slots);
    }
    undefined(i.invoke(last.resolve, &[Value::Null]));
    assert!(
        ready(collector.finish(&Local, &mut i.budget, &mut i.heap))
            .unwrap()
            .is_some()
    );
    undefined(i.invoke(first.resolve, &[Value::Undefined]));
    undefined(i.invoke(last.reject, &[Value::Undefined]));
}

/// Elements can outlive iteration. Refuse changes to their identity,
/// links or result kind without consuming the last callback.
#[test]
fn changed_element_chain_cannot_publish_a_partial_array() {
    let mut i = Instance::new();
    let [promise, resolve, reject] = i.deferred();
    let pair = Callbacks { resolve, reject };
    let mut collector = Collector::new(&mut i.heap, Collection::All, pair).unwrap();
    let [a, b, c] = [(); 3].map(|()| {
        register_indexed(&mut collector, &Local, &mut i.budget, &mut i.heap)
            .unwrap()
            .resolve
    });
    undefined(i.invoke(c, &[Value::Null]));
    undefined(i.invoke(b, &[Value::Number(5.0)]));
    assert!(
        ready(collector.finish(&Local, &mut i.budget, &mut i.heap))
            .unwrap()
            .is_none()
    );

    let [head, middle, last] = [a, b, c].map(|id| i.heap.kind(id).unwrap());
    assert!(matches!(
        Element::head(a, Collection::All, a),
        Err(Fault::InvalidState)
    ));
    let fresh = Element::head(a, Collection::All, resolve).unwrap();
    assert!(matches!(
        fresh.open(Collection::Any, resolve),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        fresh.open(Collection::All, reject),
        Err(Fault::InvalidState)
    ));
    let mut open = fresh.open(Collection::All, resolve).unwrap();
    assert!(matches!(open.append(a), Err(Fault::InvalidState)));
    let mut rejected = open.append(b).unwrap();
    assert!(matches!(open.append(b), Err(Fault::InvalidState)));
    assert!(matches!(open.append(a), Err(Fault::InvalidState)));
    assert!(matches!(
        rejected.open(Collection::All, resolve),
        Err(Fault::InvalidState)
    ));
    let (closed, _) = open.close();
    assert!(matches!(
        closed.open(Collection::All, resolve),
        Err(Fault::InvalidState)
    ));
    let foreign = Element::head(b, Collection::All, resolve).unwrap();
    // A copied observation cannot change the captured outcome.
    rejected.capture(Err(Value::Null));

    let slots = i.heap.slot_count().unwrap();
    let callee = i.heap.suspend_getter(a).unwrap();
    let deliver = |i: &mut Instance| {
        ready(settle(
            &Local,
            &mut i.budget,
            &mut i.heap,
            callee,
            Value::Boolean(true),
        ))
    };
    let element = |item| ObjectKind::PromiseFunction(Function::Element(item));
    for (first, second) in [
        (middle, middle),
        (head, last),
        (head, element(foreign)),
        (head, element(rejected)),
    ] {
        for (id, kind) in [(a, first), (b, second)] {
            assert_eq!(
                i.heap.replace_kind(&Local, &mut i.budget, id, kind),
                Err(Fault::InvalidState)
            );
        }
        assert_eq!(
            [a, b, c].map(|id| i.heap.kind(id).unwrap()),
            [head, middle, last]
        );
        assert_eq!(i.heap.slot_count().unwrap(), slots);
        assert_eq!(i.result(promise), None);
    }
    let delivery = deliver(&mut i).unwrap().unwrap();
    assert_eq!(
        i.heap.replace_kind(&Local, &mut i.budget, a, head),
        Err(Fault::InvalidState)
    );
    assert!(deliver(&mut i).unwrap().is_none());
    assert_eq!(delivery.callee, resolve);
    assert!(matches!(
        i.heap.kind(delivery.argument).unwrap(),
        ObjectKind::Array { length: 3, .. }
    ));
    for (key, expected) in [
        ("0", Value::Boolean(true)),
        ("1", Value::Number(5.0)),
        ("2", Value::Null),
    ] {
        let own = i.own(delivery.argument, key);
        assert!(own.configurable && own.enumerable);
        assert!(matches!(own.kind, Kind::Data { value, writable: true } if value == expected));
    }
    let array = Value::Object(delivery.argument);
    undefined(i.invoke(delivery.callee, &[array]));
    assert_eq!(i.result(promise), Some(Settlement::Fulfilled(array)));
    assert!(deliver(&mut i).unwrap().is_none());
}

/// Catch dynamically invokes then and does not perform a promise brand
/// check on an object supplied as the receiver.
#[test]
fn catch_uses_dynamic_then() {
    let mut i = Instance::new();
    let object = i.thenable(i.ctor);
    let step = i.start(PromiseMethod::Catch, Value::Object(object), &[Value::Null]);
    let Step::Call { resume, .. } = step else {
        panic!("missing getter")
    };
    let Step::Call {
        receiver,
        args,
        resume,
        ..
    } = i.resume(resume, Ok(Value::Object(i.ctor)))
    else {
        panic!("missing dynamic call")
    };
    assert_eq!(receiver, Value::Object(object));
    assert_eq!(args.as_ref(), &[Value::Undefined, Value::Null]);
    assert!(matches!(
        i.resume(resume, Ok(Value::Boolean(false))),
        Step::Complete(BuiltinStep::Return(Value::Boolean(false)))
    ));
}

/// Try forwards the entire argument tail. A matching returned promise
/// keeps its identity, and a thrown value becomes a rejection.
#[test]
fn try_adopts_the_callback_completion() {
    let mut i = Instance::new();
    let [p, resolve, _] = i.deferred();
    let mut args = [Value::Null; 13];
    args[0] = Value::Object(resolve);
    let ctor = Value::Object(i.ctor);
    for completion in [Ok(Value::Object(p)), Err(Value::Null)] {
        let Step::Forward {
            callee,
            receiver,
            args: jillclimb_call::Source::Skip(1),
            new_target: None,
            resume,
        } = i.start(PromiseMethod::Try, ctor, &args)
        else {
            panic!("callback not forwarded")
        };
        assert_eq!(receiver, Value::Undefined);
        assert_eq!(callee, resolve);
        let result = returned_object(i.resume(resume, completion));
        if completion.is_ok() {
            assert_eq!(result, p);
        } else {
            assert_eq!(i.result(result), Some(Settlement::Rejected(Value::Null)));
        }
    }
    let p = returned_object(i.start(PromiseMethod::Try, ctor, &[Value::Null]));
    let Some(Settlement::Rejected(Value::Object(error))) = i.result(p) else {
        panic!("non-callable argument must reject")
    };
    assert_eq!(
        i.heap.prototype(error).unwrap(),
        Some(i.heap.intrinsic(Intrinsic::TypeErrorPrototype).unwrap())
    );
    assert!(i.next().is_none());
}

/// Try checks that the receiver is an object before calling, but defers
/// construction until the callback completes.
#[test]
fn try_calls_before_checking_constructability() {
    let mut i = Instance::new();
    let callback = Value::Object(i.ctor);
    assert!(matches!(
        i.start(PromiseMethod::Try, Value::Null, &[callback]),
        Step::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
    let object = i.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    let Step::Forward { resume, .. } =
        i.start(PromiseMethod::Try, Value::Object(object), &[callback])
    else {
        panic!("callback skipped")
    };
    assert!(matches!(
        i.resume(resume, Ok(Value::Boolean(true))),
        Step::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
}

/// Cancellation during a mutable storage view rolls back staged callbacks
/// and cannot split a Promise transition from its matching queue edit.
#[test]
fn cancel_during_publication_preserves_heap_and_queue() {
    for policy in [Policy::default(), Policy::permissive()] {
        for op in [
            Transition::Settle,
            Transition::Register,
            Transition::Claim,
            Transition::Adopt,
            Transition::Dequeue,
        ] {
            let views = interrupted(&policy, op, usize::MAX);
            assert_ne!(views, 0);
            for n in 1..=views {
                assert_eq!(interrupted(&policy, op, n), n);
            }
        }
    }
}

/// Cancelling at any write before publication abandons the entire native
/// result, captured executor or pair of callbacks, even without quotas.
#[test]
fn cancellation_during_issuance_discards_every_staged_callback() {
    for policy in [Policy::default(), Policy::permissive()] {
        for op in [Issuance::Construct, Issuance::Forward, Issuance::Record] {
            let views = issue(&policy, op, usize::MAX);
            assert_ne!(views, 0);
            for cutoff in 0..=views {
                assert_eq!(issue(&policy, op, cutoff), cutoff);
            }
        }
    }
}

/// Cancellation at any mutable view rolls back updates to both the indexed
/// head and the keyed tail, including paired callbacks and staged results.
#[test]
fn cancellation_preserves_a_partial_collection() {
    #[derive(Clone, Copy, PartialEq)]
    enum Stage {
        Append,
        Capture,
        Close,
        Deliver,
    }

    fn attempt(policy: &Policy, stage: Stage, view: usize) -> usize {
        let host = CancelAt(Arc::new(AtomicUsize::new(usize::MAX)));
        let mut budget = Budget::new(policy);
        let mut heap = ready(initialize(&host, &mut budget)).unwrap();
        // Keep growth separate from publication so every mutable view is
        // part of a single edit and live storage must remain unchanged.
        ready(heap.reserve(&host, &mut budget, 40, 80)).unwrap();
        let pair = Callbacks {
            resolve: heap.intrinsic(Intrinsic::Promise).unwrap(),
            reject: heap.intrinsic(Intrinsic::Array).unwrap(),
        };
        let mut group = Collector::new(&mut heap, Collection::AllSettled, pair).unwrap();
        let first = register_indexed(&mut group, &host, &mut budget, &mut heap)
            .unwrap()
            .resolve;
        let last_pair = register_indexed(&mut group, &host, &mut budget, &mut heap).unwrap();
        let last = last_pair.resolve;
        let first_call = heap.suspend_getter(first).unwrap();
        let last_call = heap.suspend_getter(last_pair.reject).unwrap();
        if stage == Stage::Deliver {
            assert!(
                ready(settle(
                    &host,
                    &mut budget,
                    &mut heap,
                    first_call,
                    Value::Null
                ))
                .unwrap()
                .is_none()
            );
            assert!(
                ready(group.finish(&host, &mut budget, &mut heap))
                    .unwrap()
                    .is_none()
            );
        }
        let before = [first, last].map(|id| heap.kind(id).unwrap());
        let slots = heap.slot_count().unwrap();
        let memory = budget.used(Resource::MemoryBytes);
        host.0.store(view, Relaxed);
        let result = match stage {
            Stage::Append => {
                register_indexed(&mut group, &host, &mut budget, &mut heap).map(|_| None)
            }
            Stage::Close => ready(group.finish(&host, &mut budget, &mut heap)),
            Stage::Capture | Stage::Deliver => ready(settle(
                &host,
                &mut budget,
                &mut heap,
                last_call,
                Value::Null,
            )),
        };
        let views = view - host.0.load(Relaxed);
        let after = [first, last].map(|id| heap.kind(id).unwrap());
        assert_eq!(budget.used(Resource::MemoryBytes), memory);

        if view == usize::MAX {
            let delivery = result.unwrap();
            assert_ne!(before, after);
            if stage == Stage::Deliver {
                let delivery = delivery.unwrap();
                assert_eq!(delivery.callee, pair.resolve);
                assert!(matches!(
                    heap.kind(delivery.argument).unwrap(),
                    ObjectKind::Array { length: 2, .. }
                ));
            } else {
                assert!(delivery.is_none());
            }
        } else {
            assert!(matches!(result, Err(Fault::Cancelled)));
            assert_eq!(after, before);
            assert_eq!(heap.slot_count().unwrap(), slots);
            host.0.store(usize::MAX, Relaxed);
            assert!(matches!(budget.check(&host), Err(Fault::Cancelled)));
        }
        views
    }

    for policy in [Policy::default(), Policy::permissive()] {
        for stage in [Stage::Append, Stage::Capture, Stage::Close, Stage::Deliver] {
            let views = attempt(&policy, stage, usize::MAX);
            assert_ne!(views, 0);
            for n in 1..=views {
                assert_eq!(attempt(&policy, stage, n), n);
            }
        }
    }
}

/// An exhausted collector cannot append or close again. Neither a non-element
/// nor the original unpaired reject function can complete element delivery.
#[test]
fn closed_collection_rejects_invalid_callbacks() {
    let mut i = Instance::new();
    let [promise, resolve, reject] = i.deferred();
    let pair = Callbacks { resolve, reject };
    let mut group = Collector::new(&mut i.heap, Collection::All, pair).unwrap();
    let id = register_indexed(&mut group, &Local, &mut i.budget, &mut i.heap)
        .unwrap()
        .resolve;
    assert!(
        ready(group.finish(&Local, &mut i.budget, &mut i.heap))
            .unwrap()
            .is_none()
    );
    let original = i.heap.kind(id).unwrap();
    let slots = i.heap.slot_count().unwrap();
    assert!(matches!(
        register_indexed(&mut group, &Local, &mut i.budget, &mut i.heap),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        ready(group.finish(&Local, &mut i.budget, &mut i.heap)),
        Err(Fault::InvalidState)
    ));
    for endpoint in [resolve, reject] {
        let callee = i.heap.suspend_getter(endpoint).unwrap();
        assert!(matches!(
            ready(settle(
                &Local,
                &mut i.budget,
                &mut i.heap,
                callee,
                Value::Null
            )),
            Err(Fault::InvalidState)
        ));
    }
    assert_eq!(i.heap.kind(id).unwrap(), original);
    assert_eq!(i.heap.slot_count().unwrap(), slots);
    assert_eq!(i.result(promise), None);
    let Step::Call {
        callee,
        args: Arguments::One(Value::Object(array)),
        ..
    } = i.invoke(id, &[Value::Number(7.0)])
    else {
        panic!("missing aggregate delivery");
    };
    assert_eq!(callee, resolve);
    assert!(matches!(
        i.own(array, "0").kind,
        Kind::Data {
            value: Value::Number(7.0),
            ..
        }
    ));
    undefined(i.invoke(callee, &[Value::Object(array)]));
    undefined(i.invoke(id, &[Value::Null]));
    assert_eq!(
        i.result(promise),
        Some(Settlement::Fulfilled(Value::Object(array)))
    );
    assert!(i.next().is_none());
}

/// An inherited proxy's get trap receives the actual thenable. Both
/// resolving functions are already consumed when the trap is invoked.
#[test]
fn intercepted_then_claims_before_reentry() {
    let mut i = Instance::new();
    let [promise, yes, no] = i.deferred();
    ready(i.heap.reserve(&Local, &mut i.budget, 2, 0)).unwrap();
    let exotic = ObjectKind::Proxy {
        kind: jillclimb_heap::ProxyKind::Object,
        slots: Some(jillclimb_heap::ProxySlots {
            target: promise,
            handler: promise,
        }),
    };
    let proxy = i
        .heap
        .create_object(&Local, &mut i.budget, exotic, None)
        .unwrap();
    let thenable = i
        .heap
        .create_object(&Local, &mut i.budget, ObjectKind::Ordinary, Some(proxy))
        .unwrap();
    let Step::Call {
        callee,
        args: Arguments::Three([owner, Value::String(key), receiver]),
        resume,
        ..
    } = i.invoke(yes, &[Value::Object(thenable)])
    else {
        panic!("missing protected get")
    };
    assert_eq!(callee, i.heap.intrinsic(Intrinsic::ReflectGet).unwrap());
    assert_eq!(owner, Value::Object(proxy));
    assert_eq!(receiver, Value::Object(thenable));
    assert_eq!(i.heap.string(key).unwrap(), b"then".map(u16::from));
    undefined(i.invoke(no, &[Value::Null]));
    undefined(i.invoke(yes, &[Value::Null]));
    assert!(i.result(promise).is_none());
    undefined(i.resume(resume, Err(receiver)));
    assert_eq!(i.result(promise), Some(Settlement::Rejected(receiver)));
    assert!(i.next().is_none());
}

/// Revocation during a prototype lookup only prevents the
/// realm fallback for a non-object prototype.
#[test]
fn revoked_during_prototype_lookup() {
    let mut i = Instance::new();
    let ctor = i.ctor;
    ready(i.heap.reserve(&Local, &mut i.budget, 2, 0)).unwrap();
    let target = i
        .heap
        .create_bound_function(&Local, &mut i.budget, ctor, None, Value::Undefined, &[])
        .unwrap();
    for value in [Value::Null, Value::Object(ctor)] {
        ready(i.heap.reserve(&Local, &mut i.budget, 2, 0)).unwrap();
        let (proxy, revoker) = i
            .heap
            .create_revocable_proxy(
                &Local,
                &mut i.budget,
                jillclimb_heap::ProxyKind::Constructor,
                jillclimb_heap::ProxySlots {
                    target,
                    handler: ctor,
                },
                None,
            )
            .unwrap();
        let args = [Value::Object(ctor)];
        let input = Call {
            receiver: Value::Undefined,
            new_target: Some(proxy),
            args: &args,
        };
        let step = ready(call(
            &Local,
            &mut i.budget,
            &mut i.heap,
            &mut i.jobs,
            PromiseMethod::Constructor,
            input,
            builtin_constructor,
        ))
        .unwrap();
        let Step::Call { resume, callee, .. } = step else {
            panic!("missing prototype lookup")
        };
        assert_eq!(callee, i.heap.intrinsic(Intrinsic::ReflectGet).unwrap());
        i.heap.revoke_proxy(&Local, &mut i.budget, revoker).unwrap();
        let before = i.heap.slot_count().unwrap();
        let result = i.resume(resume, Ok(value));
        if value == Value::Null {
            assert!(matches!(
                result,
                Step::Complete(BuiltinStep::Error(ErrorKind::Type))
            ));
            assert_eq!(i.heap.slot_count().unwrap(), before);
        } else {
            let Step::Call { callee, resume, .. } = result else {
                panic!("missing executor")
            };
            assert_eq!(callee, ctor);
            let promise = returned_object(i.resume(resume, Ok(Value::Undefined)));
            assert_eq!(i.heap.prototype(promise).unwrap(), Some(ctor));
        }
    }
}

/// A queued adoption needs the current resolver round. A reaction needs
/// its own heap's settled source, even when another heap has the same
/// realm and object number. Rejection preserves the queue and charge.
#[test]
fn invalid_job_source_preserves_the_pending_job() {
    fn check_source(i: &mut Instance, source: ObjectId) {
        let valid = i.heap.kind(source).unwrap();
        let head = i.jobs.peek().unwrap().unwrap();
        let slots = i.heap.slot_count().unwrap();
        for invalid in [
            ObjectKind::Ordinary,
            ObjectKind::Promise(Promise::new(source).0),
            ObjectKind::Promise(Promise::completed(source, Err(Value::Number(6.0)))),
        ] {
            assert!(matches!(
                i.heap.replace_kind(&Local, &mut i.budget, source, invalid),
                Err(Fault::InvalidState)
            ));
            let mut wrong = Instance::conflicting(source, invalid);
            assert!(matches!(
                ready(NextJob::select(&mut i.jobs).unwrap().unwrap().start(
                    &Local,
                    &mut i.budget,
                    &mut wrong.heap
                )),
                Err(Fault::InvalidState)
            ));
            assert_eq!(i.heap.slot_count().unwrap(), slots);
            assert_eq!(wrong.heap.kind(source).unwrap(), invalid);
            assert_eq!(i.heap.kind(source).unwrap(), valid);
            assert_eq!(i.jobs.peek().unwrap(), Some(head));
            assert_eq!(i.budget.used(Resource::Jobs), 1);
        }
    }

    let mut i = Instance::new();
    let [source, resolve, _] = i.deferred();
    let child = i.attach(source, &[]);
    let target = i.thenable(i.ctor);
    let Step::Call { resume, .. } = i.invoke(resolve, &[Value::Object(target)]) else {
        panic!("missing then getter");
    };
    undefined(i.resume(resume, Ok(Value::Object(i.ctor))));
    check_source(&mut i, source);
    let Step::Call {
        receiver,
        args: Arguments::Two([Value::Object(fresh), _]),
        resume,
        ..
    } = i.next().unwrap()
    else {
        panic!("missing thenable job");
    };
    assert_eq!(receiver, Value::Object(target));
    undefined(i.invoke(fresh, &[Value::Number(5.0)]));
    undefined(i.resume(resume, Ok(Value::Undefined)));
    check_source(&mut i, source);
    let Step::Call { callee, args, .. } = i.next().unwrap() else {
        panic!("missing reaction");
    };
    undefined(i.invoke(callee, args.as_ref()));
    assert_eq!(
        i.result(child),
        Some(Settlement::Fulfilled(Value::Number(5.0)))
    );
    assert!(i.next().is_none());
    assert_eq!(i.budget.used(Resource::Jobs), 0);
}

/// The custom constructor must return an object and retain its captured
/// executor until resumption. Neither invalid input can publish a capability.
#[test]
fn invalid_capability_completion_preserves_the_executor() {
    let mut i = Instance::new();
    let ctor = i.heap.intrinsic(Intrinsic::Array).unwrap();
    let Step::Forward {
        args: jillclimb_call::Source::Values(Arguments::One(Value::Object(executor))),
        resume: continuation,
        ..
    } = i.start(PromiseMethod::WithResolvers, Value::Object(ctor), &[])
    else {
        panic!("missing capability constructor");
    };
    let [p, yes, no] = i.deferred();
    undefined(i.invoke(executor, &[Value::Object(yes), Value::Object(no)]));
    let saved = i.heap.kind(executor).unwrap();
    let slots = i.heap.slot_count().unwrap();
    let other = ObjectKind::Builtin(Builtin::Promise(PromiseMethod::Species));
    assert!(matches!(
        i.heap.replace_kind(&Local, &mut i.budget, executor, other),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        ready(resume(
            &Local,
            &mut i.budget,
            &mut i.heap,
            &mut i.jobs,
            continuation,
            Ok(Value::Null),
            builtin_constructor
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(i.heap.kind(executor).unwrap(), saved);
    assert_eq!(i.heap.slot_count().unwrap(), slots);
    assert!(i.jobs.peek().unwrap().is_none());
    let record = returned_object(i.resume(continuation, Ok(Value::Object(p))));
    assert_eq!(i.read_capability(record), [p, yes, no]);
}

/// Construction fails with a guest `TypeError`. A mismatched promise brand
/// instead stops dispatch with a fault. Neither consumes the resolving pair.
#[test]
fn invalid_dispatch_does_not_consume_the_resolver() {
    let mut i = Instance::new();
    let [p, yes, _] = i.deferred();
    let function = i.heap.suspend_getter(yes).unwrap();
    let mut input = Call {
        receiver: Value::Object(i.ctor),
        new_target: Some(i.ctor),
        args: &[Value::Null],
    };
    let original = i.heap.kind(p).unwrap();
    let slots = i.heap.slot_count().unwrap();
    assert!(matches!(
        ready(call(
            &Local,
            &mut i.budget,
            &mut i.heap,
            &mut i.jobs,
            PromiseMethod::Resolve,
            input,
            builtin_constructor
        )),
        Ok(Step::Complete(BuiltinStep::Error(ErrorKind::Type)))
    ));
    let dispatch = |i: &mut Instance, input: Call<'_>| {
        ready(invoke(
            &Local,
            &mut i.budget,
            &mut i.heap,
            &mut i.jobs,
            function,
            input,
            builtin_constructor,
        ))
    };
    assert!(matches!(
        dispatch(&mut i, input),
        Ok(Step::Complete(BuiltinStep::Error(ErrorKind::Type)))
    ));
    assert_eq!(i.heap.kind(p).unwrap(), original);
    input.new_target = None;
    assert!(matches!(
        i.heap
            .replace_kind(&Local, &mut i.budget, p, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    ));
    let mut wrong = Instance::conflicting(p, ObjectKind::Ordinary);
    assert!(matches!(
        dispatch(&mut wrong, input),
        Err(Fault::InvalidState)
    ));
    assert_eq!(wrong.heap.kind(p).unwrap(), ObjectKind::Ordinary);
    assert_eq!(i.heap.kind(p).unwrap(), original);
    assert_eq!(i.heap.slot_count().unwrap(), slots);
    assert!(i.jobs.peek().unwrap().is_none());
    undefined(dispatch(&mut i, input).unwrap());
    assert_eq!(i.result(p), Some(Settlement::Fulfilled(Value::Null)));
}

/// Without an explicit loader the head stays available. A loaded
/// namespace and a thrown value take the normal intrinsic settlement path.
#[test]
fn import_jobs_require_a_loader_and_issue_once() {
    let mut i = Instance::new();
    let ns = ready(i.heap.create_namespace(&Local, &mut i.budget, 0)).unwrap();
    let specifier = i.heap.intern(&Local, &mut i.budget, &[0xd800]).unwrap();
    for result in [Ok(ns), Err(Value::Object(ns))] {
        ready(i.heap.reserve(&Local, &mut i.budget, 1, 0)).unwrap();
        let proto = i.heap.intrinsic(Intrinsic::PromisePrototype).unwrap();
        let shell = i
            .heap
            .create_import_shell(&Local, &mut i.budget, Some(proto), Some(1))
            .unwrap();
        let name = jillclimb_value::ModuleName::source(specifier);
        let request = shell.prepare(&i.heap, name).unwrap();
        ready(i.jobs.reserve(&Local, &mut i.budget)).unwrap();
        let id = i
            .heap
            .enqueue_import(&Local, &mut i.budget, &mut i.jobs, request)
            .unwrap();
        let load = Import {
            promise: id,
            referrer: 1,
            name,
        };
        assert!(matches!(
            NextJob::select(&mut i.jobs),
            Err(Fault::MissingCapability(Capability::ModuleLoader))
        ));
        let selection = i.jobs.select().unwrap().unwrap();
        assert_eq!(selection.job(), Job::Import(load));
        i.heap
            .dispatch_job(
                &Local,
                &mut i.budget,
                &mut i.jobs,
                selection.dispatch().unwrap(),
            )
            .unwrap();
        jillclimb_heap::ImportDelivery::ready(&mut i.heap, &mut i.jobs, id, result)
            .unwrap()
            .enqueue(&Local, &mut i.budget)
            .unwrap();
        let Some(Step::Call { callee, args, .. }) = i.next() else {
            panic!("no settlement call")
        };
        assert_eq!(args.as_ref(), &[Value::Object(ns)]);
        undefined(i.invoke(callee, args.as_ref()));
        undefined(i.invoke(callee, &[Value::Null]));
        let expected = match result {
            Ok(id) => Settlement::Fulfilled(Value::Object(id)),
            Err(reason) => Settlement::Rejected(reason),
        };
        assert_eq!(i.result(id), Some(expected));
        assert!(i.next().is_none());
    }
}

/// A claimed pair and a dequeued thenable may have identical indices in
/// two heaps. Neither a getter nor a throwing job can settle its peer.
#[test]
fn detached_replies_belong_to_the_issuing_heap() {
    for queued in [false, true] {
        let [(mut first, p, a), (mut second, q, b)] = [(), ()].map(|()| {
            let mut i = Instance::new();
            let [p, resolve, _] = i.deferred();
            let object = i.thenable(i.ctor);
            let Step::Call { mut resume, .. } = i.invoke(resolve, &[Value::Object(object)]) else {
                panic!("missing then getter")
            };
            if queued {
                undefined(i.resume(resume, Ok(Value::Object(i.ctor))));
                let Step::Call { resume: next, .. } = i.next().unwrap() else {
                    panic!("missing thenable job")
                };
                resume = next;
            }
            (i, p, resume)
        });
        assert_eq!(p, q);
        assert_eq!(a.is_internal_handler(&first.heap), Ok(false));
        assert_eq!(
            a.is_internal_handler(&second.heap),
            Err(Fault::InvalidState)
        );
        let before = second.budget.used(Resource::Fuel);
        let wrong = ready(resume(
            &Local,
            &mut second.budget,
            &mut second.heap,
            &mut second.jobs,
            a,
            Err(Value::Null),
            builtin_constructor,
        ));
        assert!(
            matches!(wrong, Err(Fault::InvalidState)),
            "{wrong:?} {:?}",
            second.result(q)
        );
        assert_eq!(second.budget.used(Resource::Fuel), before);
        assert_eq!(second.result(q), None);
        undefined(second.resume(b, Err(Value::Boolean(true))));
        undefined(first.resume(a, Err(Value::Null)));
        assert_eq!(
            second.result(q),
            Some(Settlement::Rejected(Value::Boolean(true)))
        );
        assert_eq!(first.result(p), Some(Settlement::Rejected(Value::Null)));
    }
}

/// A detached resolving function cannot claim a same-index promise in a
/// different heap, even if both have the same outstanding round.
#[test]
fn invocation_requires_the_published_callee() {
    let mut first = Instance::new();
    let mut second = Instance::new();
    let [p, resolve, _] = first.deferred();
    assert_eq!(second.deferred()[0], p);
    let function = first.heap.suspend_getter(resolve).unwrap();
    let input = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[Value::Null],
    };
    let invoke_with = |i: &mut Instance, function| {
        ready(invoke(
            &Local,
            &mut i.budget,
            &mut i.heap,
            &mut i.jobs,
            function,
            input,
            builtin_constructor,
        ))
    };
    let before = second.budget.used(Resource::Fuel);
    let non_callback = second.heap.suspend_getter(p).unwrap();
    assert!(matches!(
        invoke_with(&mut second, non_callback),
        Err(Fault::InvalidState)
    ));
    let wrong = invoke_with(&mut second, function);
    assert!(
        matches!(wrong, Err(Fault::InvalidState)),
        "{wrong:?} {:?}",
        second.result(p)
    );
    assert_eq!(second.result(p), None);
    assert_eq!(second.budget.used(Resource::Fuel), before);
    undefined(invoke_with(&mut first, function).unwrap());
    assert_eq!(first.result(p), Some(Settlement::Fulfilled(Value::Null)));
}

/// A suspended finally must create its helpers in the method's realm.
#[test]
fn continuation_rejects_a_different_active_realm() {
    let mut i = Instance::new();
    let (slots, units) = jillclimb_bootstrap::additional_capacity().unwrap();
    ready(i.heap.reserve(&Local, &mut i.budget, slots, units)).unwrap();
    jillclimb_bootstrap::populate(
        &Local,
        &mut i.budget,
        i.heap.batch(),
        core::num::NonZeroU32::MIN,
    )
    .unwrap()
    .commit();
    let secondary = i.heap.realm();
    i.heap.enter_realm(RealmId::PRIMARY).unwrap();
    let [source, handler, _] = i.deferred();
    let Step::Call { resume: next, .. } = i.start(
        PromiseMethod::Finally,
        Value::Object(source),
        &[Value::Object(handler)],
    ) else {
        panic!("missing species getter");
    };
    let result = Ok(Value::Object(i.ctor));
    i.heap.enter_realm(secondary).unwrap();
    let count = i.heap.slot_count().unwrap();
    assert!(matches!(
        ready(resume(
            &Local,
            &mut i.budget,
            &mut i.heap,
            &mut i.jobs,
            next,
            result,
            builtin_constructor
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(i.heap.slot_count().unwrap(), count);
    i.heap.enter_realm(RealmId::PRIMARY).unwrap();
    let Step::Call { args, .. } = i.resume(next, result) else {
        panic!("missing then call");
    };
    assert_eq!(args.as_ref().len(), 2);
    for &arg in args.as_ref() {
        let Value::Object(helper) = arg else { panic!() };
        assert_eq!(i.heap.realm_of(helper).unwrap(), RealmId::PRIMARY);
    }
}

/// Iterator continuations cannot select callbacks from provisional or foreign slots.
#[test]
fn continuation_rejects_uncommitted_or_foreign_iterator_state() {
    use jillclimb_promise_iterate::{Task, run};

    let mut a = Instance::new();
    let mut b = Instance::new();
    let [promise, resolve, reject] = a.deferred();
    assert_eq!(b.deferred(), [promise, resolve, reject]);
    let task = Task::Start {
        capability: jillclimb_promise_objects::Capability {
            promise,
            callbacks: Callbacks { resolve, reject },
        },
        ctor: a.ctor,
        iterable: Value::Null,
        kind: None,
    };
    let jillclimb_call::CallStep::Call { resume, callee, .. } =
        ready(run(&Local, &mut a.budget, &mut a.heap, task)).unwrap()
    else {
        panic!()
    };
    assert_eq!(callee, reject);
    let next = Task::Resume(resume, Ok(Value::Undefined));
    assert!(matches!(
        ready(run(&Local, &mut b.budget, &mut b.heap, next)),
        Err(Fault::InvalidState)
    ));
    {
        let mut batch = a.heap.batch();
        assert!(matches!(
            ready(run(&Local, &mut a.budget, &mut batch, task)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            ready(run(&Local, &mut a.budget, &mut batch, next)),
            Err(Fault::InvalidState)
        ));
    }
    assert!(
        matches!(ready(run(&Local, &mut a.budget, &mut a.heap, next)).unwrap(),
        jillclimb_call::CallStep::Complete(BuiltinStep::Return(Value::Object(id))) if id == promise)
    );
}

/// Admission examines both callbacks and leaves the queue head intact.
#[test]
fn checkpoint_requires_two_normally_returning_callbacks() {
    let mut i = Instance::new();
    ready(i.jobs.reserve(&Local, &mut i.budget)).unwrap();
    let [source, finish, _] = i.deferred();
    undefined(i.invoke(finish, &[]));
    let [_, resolve, _] = i.deferred();
    let [_, _, reject] = i.deferred();
    ready(i.heap.reserve(&Local, &mut i.budget, 4, 8)).unwrap();
    let [spent, throwing] = [
        Settlement::Fulfilled(Value::Undefined),
        Settlement::Rejected(Value::Null),
    ]
    .map(|outcome| {
        i.heap
            .create_object(
                &Local,
                &mut i.budget,
                ObjectKind::PromiseFunction(Function::Thunk(outcome)),
                None,
            )
            .unwrap()
    });
    for (resolve, reject, admitted) in [
        (throwing, reject, false),
        (resolve, throwing, false),
        (spent, spent, true),
        (resolve, spent, true),
        (spent, reject, true),
        (resolve, reject, true),
        (reject, resolve, true),
    ] {
        i.heap
            .batch()
            .commit_reaction(
                &Local,
                &mut i.budget,
                &mut i.jobs,
                source,
                Reactions::Then {
                    fulfilled: None,
                    rejected: None,
                    capability: Callbacks { resolve, reject },
                },
                RealmId::PRIMARY,
            )
            .unwrap();
        let head = i.jobs.peek().unwrap();
        assert_eq!(
            NextJob::at_checkpoint(&mut i.jobs, &i.heap)
                .unwrap()
                .is_some(),
            admitted
        );
        assert_eq!(i.jobs.peek().unwrap(), head);
        let Step::Call { callee, .. } = i.next().unwrap() else {
            panic!("missing forward call")
        };
        assert_eq!(callee, resolve);
    }
}
