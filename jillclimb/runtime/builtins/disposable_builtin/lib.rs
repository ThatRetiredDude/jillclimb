//! ECMA-262 disposable stack objects. Observable reads and calls return
//! to the VM, including disposal of a nested stack.
#![no_std]

use core::pin::pin;

use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, Call, CallStep, ErrorKind};
use jillclimb_constructor_prototype::Step;
use jillclimb_disposal::{Action, List, Method, Mode, Stack};
use jillclimb_heap::{
    Capture, Heap, HeapHost, ObjectKind, PendingGetter, Registration, ResourceCursor, ResourceRoot,
    Resources,
};
use jillclimb_intrinsic::{DisposableMethod, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));
const DONE: CallStep<Resume> = Complete(Return(Value::Undefined));

/// Even after the last resource cursor, a reply may expose or suppress
/// a previous error whose references belong to the disposing heap.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Phase>);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Prototype {
        mode: Mode,
        lookup: jillclimb_constructor_prototype::Lookup,
    },
    Method {
        resource: ObjectId,
        lookup: Lookup,
    },
    Dispose {
        next: Option<ResourceCursor<Method>>,
        error: Option<Value>,
    },
}

#[derive(Clone, Copy, Debug)]
enum Lookup {
    Sync(ResourceRoot<Method>),
    Async(ResourceRoot<Action>),
    Fallback(ResourceRoot<Action>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Adopt,
    Defer,
    Dispose,
    Disposed,
    Move,
    Use,
}

/// Both brands share the same registration and transfer steps.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: DisposableMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.check(host)?;
    let (mode, operation) = match method {
        DisposableMethod::Constructor | DisposableMethod::AsyncConstructor => {
            let Some(target) = call.new_target else {
                return Ok(TYPE_ERROR);
            };
            let mode = if method == DisposableMethod::Constructor {
                Mode::Sync
            } else {
                Mode::Async
            };
            let step = pin!(jillclimb_constructor_prototype::begin(
                host,
                budget,
                heap,
                target,
                prototype(mode)
            ))
            .await?;
            return match step {
                Step::Ready(proto) => pin!(create(host, budget, heap, mode, proto)).await,
                Step::Invoke(step) => step.try_map_resume(|lookup| {
                    heap.suspend_getter(Phase::Prototype { mode, lookup })
                        .map(Resume)
                }),
            };
        }
        DisposableMethod::Adopt => (Mode::Sync, Operation::Adopt),
        DisposableMethod::AsyncAdopt => (Mode::Async, Operation::Adopt),
        DisposableMethod::Defer => (Mode::Sync, Operation::Defer),
        DisposableMethod::AsyncDefer => (Mode::Async, Operation::Defer),
        DisposableMethod::Dispose => (Mode::Sync, Operation::Dispose),
        DisposableMethod::Disposed => (Mode::Sync, Operation::Disposed),
        DisposableMethod::AsyncDisposed => (Mode::Async, Operation::Disposed),
        DisposableMethod::Move => (Mode::Sync, Operation::Move),
        DisposableMethod::AsyncMove => (Mode::Async, Operation::Move),
        DisposableMethod::Use => (Mode::Sync, Operation::Use),
        DisposableMethod::AsyncUse => (Mode::Async, Operation::Use),
        // The VM enters disposeAsync directly to park awaiting guest frames.
        DisposableMethod::DisposeAsync => return Err(Fault::Unsupported),
    };
    let Value::Object(receiver) = call.receiver else {
        return Ok(TYPE_ERROR);
    };
    let Some(stack) = heap.disposable_stack(receiver)? else {
        return Ok(TYPE_ERROR);
    };
    if stack.mode() != mode || call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    let disposed = stack.owner() != Some(receiver);
    if disposed && !matches!(operation, Operation::Dispose | Operation::Disposed) {
        return Ok(Complete(Error(ErrorKind::Reference)));
    }
    let value = call.arg(0);
    match operation {
        Operation::Disposed => Ok(Complete(Return(Value::Boolean(disposed)))),
        Operation::Dispose => {
            if disposed {
                return Ok(DONE);
            }
            let cursor = heap.dispose_stack(host, budget, receiver)?;
            next(host, budget, heap, cursor, None)
        }
        Operation::Move => {
            let prototype = heap.intrinsic(prototype(mode))?;
            pin!(heap.reserve(host, budget, 1, 0)).await?;
            let new = heap
                .batch()
                .commit_stack_move(host, budget, receiver, Some(prototype))?;
            Ok(Complete(Return(Value::Object(new))))
        }
        Operation::Adopt | Operation::Defer => {
            let adopt = operation == Operation::Adopt;
            let callback = if adopt { call.arg(1) } else { value };
            let Value::Object(method) = callback else {
                return Ok(TYPE_ERROR);
            };
            if !heap.kind(method)?.is_callable() {
                return Ok(TYPE_ERROR);
            }
            let action = if adopt {
                Capture::Adopt { method, value }
            } else {
                Capture::Defer(method)
            };
            pin!(heap.add_resource(host, budget, stack.resources().register(action))).await?;
            Ok(if adopt { Complete(Return(value)) } else { DONE })
        }
        Operation::Use => {
            if matches!(value, Value::Null | Value::Undefined) {
                if let Resources::Async(root) = stack.resources() {
                    pin!(heap.add_resource(host, budget, Registration::Empty(root))).await?;
                }
                return Ok(Complete(Return(value)));
            }
            let Value::Object(resource) = value else {
                return Ok(TYPE_ERROR);
            };
            let lookup = match stack.resources() {
                Resources::Sync(root) => Lookup::Sync(root),
                Resources::Async(root) => Lookup::Async(root),
            };
            lookup_method(heap, resource, lookup)
        }
    }
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    let phase = resume.0.enter(heap)?;
    budget.check(host)?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    budget.check(host)?;
    match (phase, result) {
        (Phase::Method { .. } | Phase::Prototype { .. }, Err(value)) => Ok(Complete(Throw(value))),
        (Phase::Prototype { mode, lookup }, Ok(value)) => {
            let Some(proto) = lookup.finish(host, budget, heap, value)? else {
                return Ok(TYPE_ERROR);
            };
            pin!(create(host, budget, heap, mode, proto)).await
        }
        (Phase::Method { resource, lookup }, Ok(value)) => {
            if let Lookup::Async(root) = lookup
                && matches!(value, Value::Undefined | Value::Null)
            {
                return lookup_method(heap, resource, Lookup::Fallback(root));
            }
            let Value::Object(method) = value else {
                return Ok(TYPE_ERROR);
            };
            if !heap.kind(method)?.is_callable() {
                return Ok(TYPE_ERROR);
            }
            let direct = Capture::Use {
                method,
                receiver: resource,
            };
            let registration = match lookup {
                Lookup::Sync(root) => Registration::Sync(root, direct),
                Lookup::Async(root) => Registration::Async(root, direct),
                Lookup::Fallback(root) => Registration::Fallback {
                    root,
                    method,
                    receiver: resource,
                },
            };
            pin!(heap.add_resource(host, budget, registration)).await?;
            Ok(Complete(Return(Value::Object(resource))))
        }
        (
            Phase::Dispose {
                next: cursor,
                mut error,
            },
            result,
        ) => {
            if let Err(thrown) = result {
                error = Some(pin!(combine(host, budget, heap, error, thrown)).await?);
            }
            next(host, budget, heap, cursor, error)
        }
    }
}

/// Continue through every cleanup. The most recent throw suppresses
/// the previous one, even when either thrown value is undefined.
pub async fn combine<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    prior: Option<Value>,
    thrown: Value,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Some(previous) = prior {
        let id = pin!(jillclimb_error_object::suppressed(
            host, budget, heap, thrown, previous
        ))
        .await?;
        Ok(Value::Object(id))
    } else {
        Ok(thrown)
    }
}

/// Describe the call without authority to change the active realm.
pub const fn invoke<R>(action: Method, resume: R) -> CallStep<R>
where
    R: Copy,
{
    let (callee, receiver, args) = match action {
        Method::Use { method, receiver } => (method, Value::Object(receiver), Arguments::None),
        Method::Adopt { method, value, .. } => (method, Value::Undefined, Arguments::One(value)),
        Method::Defer(method) => (method, Value::Undefined, Arguments::None),
    };
    CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    }
}

fn next<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    cursor: Option<ResourceCursor<Method>>,
    error: Option<Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(id) = cursor else {
        return Ok(if let Some(value) = error {
            Complete(Throw(value))
        } else {
            DONE
        });
    };
    let (action, next) = id.enter(host, budget, heap)?;
    let pending = heap.suspend_getter(Phase::Dispose { next, error })?;
    Ok(invoke(action, Resume(pending)))
}

const fn prototype(mode: Mode) -> Intrinsic {
    match mode {
        Mode::Sync => Intrinsic::DisposableStackPrototype,
        Mode::Async => Intrinsic::AsyncDisposableStackPrototype,
    }
}

async fn create<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    mode: Mode,
    proto: ObjectId,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let kind = ObjectKind::DisposableStack(Stack::Original(List::new(mode)));
    let object = heap.create_object(host, budget, kind, Some(proto))?;
    Ok(Complete(Return(Value::Object(object))))
}

fn lookup_method<H>(
    heap: &mut Heap<H>,
    resource: ObjectId,
    lookup: Lookup,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let symbol = if matches!(lookup, Lookup::Async(_)) {
        WellKnownSymbol::AsyncDispose
    } else {
        WellKnownSymbol::Dispose
    };
    let key = jillclimb_value::PropertyKey::Symbol(heap.well_known(symbol)?);
    let pending = heap.suspend_getter(Phase::Method { resource, lookup })?;
    jillclimb_proxy_trap::reflect(
        heap,
        resource,
        jillclimb_proxy_trap::Reflect::Get {
            key: key.into(),
            receiver: None,
        },
        Resume(pending),
    )
}
