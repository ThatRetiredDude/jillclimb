//! ECMA-262 disposable stack objects. Observable reads and calls return
//! to the VM, including disposal of a nested stack.
#![no_std]

use core::pin::pin;

use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, Call, CallStep, ErrorKind};
use jillclimb_constructor_prototype::Step;
use jillclimb_disposal::{Action, List, Mode, ResourceId, Stack};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{DisposableMethod, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));
const DONE: CallStep<Resume> = Complete(Return(Value::Undefined));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Prototype {
        mode: Mode,
        target: ObjectId,
    },
    Method {
        root: ObjectId,
        resource: ObjectId,
        lookup: Lookup,
    },
    Dispose {
        root: ObjectId,
        next: Option<ResourceId>,
        error: Option<Value>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lookup {
    Sync,
    Async,
    Fallback,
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
                Step::Invoke(step) => {
                    Ok(step.map_resume(|()| Resume(Phase::Prototype { mode, target })))
                }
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
    let Some((root, list)) = heap.disposable_stack(receiver)? else {
        return Ok(TYPE_ERROR);
    };
    if list.mode() != mode || call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    let disposed = list.owner(root) != Some(receiver);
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
            heap.transition(host, budget, root, |_| {
                Ok(ObjectKind::DisposableStack(Stack::Original(
                    list.disposed(),
                )))
            })?;
            next(host, budget, heap, root, list.head(), None)
        }
        Operation::Move => {
            let prototype = heap.intrinsic(prototype(mode))?;
            pin!(heap.reserve(host, budget, 1, 0)).await?;
            let mut batch = heap.batch();
            let new = batch.create_object(
                host,
                budget,
                ObjectKind::DisposableStack(Stack::Moved(root)),
                Some(prototype),
            )?;
            let kind = ObjectKind::DisposableStack(Stack::Original(list.transferred(new)));
            batch.commit_kind(host, budget, root, kind)?;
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
                Action::Adopt {
                    realm: heap.realm(),
                    method,
                    value,
                }
            } else {
                Action::Defer(method)
            };
            pin!(heap.add_resource(host, budget, root, action)).await?;
            Ok(if adopt { Complete(Return(value)) } else { DONE })
        }
        Operation::Use => {
            if matches!(value, Value::Null | Value::Undefined) {
                if mode == Mode::Async {
                    pin!(heap.add_resource(host, budget, root, Action::Empty)).await?;
                }
                return Ok(Complete(Return(value)));
            }
            let Value::Object(resource) = value else {
                return Ok(TYPE_ERROR);
            };
            let lookup = if mode == Mode::Sync {
                Lookup::Sync
            } else {
                Lookup::Async
            };
            lookup_method(heap, root, resource, lookup)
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
    budget.check(host)?;
    match (resume.0, result) {
        (Phase::Method { .. } | Phase::Prototype { .. }, Err(value)) => Ok(Complete(Throw(value))),
        (Phase::Prototype { mode, target }, Ok(value)) => {
            let Some(proto) = jillclimb_constructor_prototype::finish(
                host,
                budget,
                heap,
                target,
                value,
                prototype(mode),
            )?
            else {
                return Ok(TYPE_ERROR);
            };
            pin!(create(host, budget, heap, mode, proto)).await
        }
        (
            Phase::Method {
                root,
                resource,
                lookup,
            },
            Ok(value),
        ) => {
            if lookup == Lookup::Async && matches!(value, Value::Undefined | Value::Null) {
                return lookup_method(heap, root, resource, Lookup::Fallback);
            }
            let Value::Object(method) = value else {
                return Ok(TYPE_ERROR);
            };
            if !heap.kind(method)?.is_callable() {
                return Ok(TYPE_ERROR);
            }
            let action = Action::Use {
                method,
                receiver: resource,
                fallback: lookup == Lookup::Fallback,
            };
            pin!(heap.add_resource(host, budget, root, action)).await?;
            Ok(Complete(Return(Value::Object(resource))))
        }
        (
            Phase::Dispose {
                root,
                next: cursor,
                mut error,
            },
            result,
        ) => {
            if let Err(thrown) = result {
                error = Some(pin!(combine(host, budget, heap, error, thrown)).await?);
            }
            next(host, budget, heap, root, cursor, error)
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

pub fn invoke<H, R>(
    heap: &mut Heap<H>,
    action: Action,
    resume: R,
) -> Result<Option<CallStep<R>>, Fault<H::Error>>
where
    H: HeapHost,
    R: Copy,
{
    let (callee, receiver, args) = match action {
        Action::Use {
            method, receiver, ..
        } => (method, Value::Object(receiver), Arguments::None),
        Action::Adopt {
            realm,
            method,
            value,
        } => {
            // Both adopt methods create a built-in closure. Its realm owns
            // proxy argument arrays, not the method disposing the stack.
            // The VM re-enters the disposing frame when the callback returns.
            heap.enter_realm(realm)?;
            (method, Value::Undefined, Arguments::One(value))
        }
        Action::Defer(method) => (method, Value::Undefined, Arguments::None),
        Action::Empty => return Ok(None),
    };
    Ok(Some(CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    }))
}

fn next<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    root: ObjectId,
    cursor: Option<ResourceId>,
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
    budget.charge(host, Resource::Fuel, 1)?;
    let (action, next) = heap.resource(root, id)?;
    invoke(heap, action, Resume(Phase::Dispose { root, next, error }))?.ok_or(Fault::InvalidState)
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
    heap: &Heap<H>,
    root: ObjectId,
    resource: ObjectId,
    lookup: Lookup,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let symbol = if lookup == Lookup::Async {
        WellKnownSymbol::AsyncDispose
    } else {
        WellKnownSymbol::Dispose
    };
    let key = Value::Symbol(heap.well_known(symbol)?);
    Ok(CallStep::Call {
        callee: heap.intrinsic(Intrinsic::ReflectGet)?,
        receiver: Value::Undefined,
        args: Arguments::Two([Value::Object(resource), key]),
        resume: Resume(Phase::Method {
            root,
            resource,
            lookup,
        }),
    })
}
