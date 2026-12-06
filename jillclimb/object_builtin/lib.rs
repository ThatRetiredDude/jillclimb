//! ECMA-262 native methods of the realm's Object constructor and prototype.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use call::BuiltinStep::Return;
use call::CallStep::Complete;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, HeapHost, Integrity};
use intrinsic::ObjectMethod;
use object_definitions::Target;
use own_properties::Properties;
use policy::{Budget, Fault, Resource};
use to_object::to_object;
use value::Value;

macro_rules! invoke {
    ($action:ident, $handler:expr) => {{
        let mut result = Err(Fault::InvalidState);
        pin!(call::wrap(
            pin!($handler),
            |next| Resume(Action::$action(next)),
            &mut result
        ))
        .await;
        result
    }};
}

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Opaque state retained by the calling guest frame.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Action);

impl Resume {
    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self.0 {
            Action::Prototype(_)
            | Action::Value(_)
            | Action::Tag(_)
            | Action::Property(_)
            | Action::Iterable(_) => Ok(()),
            Action::Definitions(next) => next.abandon(budget, heap),
            Action::Own(next) => next.abandon(budget, heap),
            Action::Assign(next) => next.copy.abandon(budget, heap),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Prototype(object_prototype::Resume),
    Value(Returned),
    Tag(object_tag::Resume),
    Property(object_property::Resume),
    Definitions(object_definitions::Resume),
    Own(own_properties::Resume),
    Iterable(object_iterable::Resume),
    Assign(Assignment),
}

#[derive(Clone, Copy, Debug)]
struct Assignment {
    next: usize,
    copy: copy_properties::Resume,
}

#[derive(Clone, Copy, Debug)]
enum Returned {
    Return,
    InvokeToString,
}

enum Operation {
    Prototype,
    Assign,
    Property,
    Done(BuiltinStep),
    Definitions(Target),
    Own(Properties),
    Iterable,
    Tag,
    LocaleString,
}

/// Synchronous guest operations can be used without a guest call stack.
/// Embedders with a guest frame dispatcher must use `begin`.
pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ObjectMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(begin(host, budget, heap, method, call)).await?;
    match step {
        Complete(outcome) => Ok(outcome),
        CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => {
            resume.abandon(budget, heap)?;
            Err(Fault::Unsupported)
        }
    }
}

/// Run with the same heap and budget as the calling guest frame.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ObjectMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    match prepare(host, budget, heap, method, call)? {
        Operation::Prototype => invoke!(
            Prototype,
            object_prototype::begin(host, budget, heap, method, call)
        ),
        Operation::Assign => invoke!(Assign, assign(host, budget, heap, call, None)),
        Operation::Property => invoke!(
            Property,
            object_property::begin(host, budget, heap, method, call)
        ),
        Operation::Iterable => invoke!(
            Iterable,
            object_iterable::begin(host, budget, heap, method, call)
        ),
        Operation::Done(outcome) => Ok(Complete(outcome)),
        Operation::Tag => invoke!(Tag, object_tag::begin(host, budget, heap, call.receiver)),
        Operation::LocaleString => pin!(locale_string(host, budget, heap, call.receiver)).await,
        Operation::Own(selection) => invoke!(
            Own,
            own_properties::begin(host, budget, heap, call.arg(0), selection)
        ),
        Operation::Definitions(target) => invoke!(
            Definitions,
            object_definitions::begin(host, budget, heap, target, call.arg(1))
        ),
    }
}

fn prepare<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ObjectMethod,
    call: Call<'_>,
) -> Result<Operation, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if call.new_target.is_some() && method != ObjectMethod::Constructor {
        return Ok(Operation::Done(TYPE_ERROR));
    }
    let arg = call.arg(0);
    let step = match method {
        ObjectMethod::Create => {
            let prototype = if let Value::Object(id) = arg {
                Some(id)
            } else if matches!(arg, Value::Null) {
                None
            } else {
                return Ok(Operation::Done(TYPE_ERROR));
            };
            return Ok(Operation::Definitions(Target::Create(prototype)));
        }
        ObjectMethod::DefineProperties => {
            let Value::Object(object) = arg else {
                return Ok(Operation::Done(TYPE_ERROR));
            };
            return Ok(Operation::Definitions(Target::Existing(object)));
        }
        ObjectMethod::Is => Return(Value::Boolean(arg.same_value(call.arg(1)))),
        ObjectMethod::IsExtensible => {
            let extensible = if let Value::Object(id) = arg {
                heap.extensible(id)?
            } else {
                false
            };
            Return(Value::Boolean(extensible))
        }
        ObjectMethod::PreventExtensions => {
            if let Value::Object(id) = arg {
                heap.prevent_extensions(host, budget, id)?;
            }
            Return(arg)
        }
        ObjectMethod::Seal | ObjectMethod::Freeze => {
            if let Value::Object(id) = arg {
                let level = if method == ObjectMethod::Seal {
                    Integrity::Sealed
                } else {
                    Integrity::Frozen
                };
                heap.set_integrity(host, budget, id, level)?;
            }
            Return(arg)
        }
        ObjectMethod::IsSealed | ObjectMethod::IsFrozen => {
            let level = if method == ObjectMethod::IsSealed {
                Integrity::Sealed
            } else {
                Integrity::Frozen
            };
            let holds = if let Value::Object(id) = arg {
                heap.test_integrity(host, budget, id, level)?
            } else {
                true
            };
            Return(Value::Boolean(holds))
        }
        ObjectMethod::Constructor
        | ObjectMethod::GetPrototypeOf
        | ObjectMethod::SetPrototypeOf
        | ObjectMethod::ProtoGet
        | ObjectMethod::ProtoSet
        | ObjectMethod::IsPrototypeOf
        | ObjectMethod::ValueOf => return Ok(Operation::Prototype),
        ObjectMethod::HasOwn
        | ObjectMethod::HasOwnProperty
        | ObjectMethod::PropertyIsEnumerable
        | ObjectMethod::GetOwnPropertyDescriptor
        | ObjectMethod::DefineProperty
        | ObjectMethod::DefineGetter
        | ObjectMethod::DefineSetter
        | ObjectMethod::LookupGetter
        | ObjectMethod::LookupSetter => return Ok(Operation::Property),
        ObjectMethod::ToString => return Ok(Operation::Tag),
        ObjectMethod::ToLocaleString => return Ok(Operation::LocaleString),
        ObjectMethod::GetOwnPropertyNames => return Ok(Operation::Own(Properties::Names)),
        ObjectMethod::GetOwnPropertySymbols => return Ok(Operation::Own(Properties::Symbols)),
        ObjectMethod::GetOwnPropertyDescriptors => {
            return Ok(Operation::Own(Properties::Descriptors));
        }
        ObjectMethod::Keys => return Ok(Operation::Own(Properties::Keys)),
        ObjectMethod::Entries => return Ok(Operation::Own(Properties::Entries)),
        ObjectMethod::Values => return Ok(Operation::Own(Properties::Values)),
        ObjectMethod::Assign => return Ok(Operation::Assign),
        ObjectMethod::FromEntries | ObjectMethod::GroupBy => {
            return Ok(Operation::Iterable);
        }
    };
    Ok(Operation::Done(step))
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    state: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let use_value = match state.0 {
        Action::Prototype(next) => {
            return invoke!(
                Prototype,
                object_prototype::resume(host, budget, heap, next, result)
            );
        }
        Action::Assign(next) => {
            return invoke!(
                Assign,
                assign(host, budget, heap, call, Some((next, result)))
            );
        }
        Action::Property(next) => {
            return invoke!(
                Property,
                object_property::resume(host, budget, heap, next, call, result)
            );
        }
        Action::Iterable(next) => {
            return invoke!(
                Iterable,
                object_iterable::resume(host, budget, heap, next, call, result)
            );
        }
        Action::Definitions(next) => {
            return invoke!(
                Definitions,
                object_definitions::resume(host, budget, heap, next, result)
            );
        }
        Action::Own(next) => {
            return invoke!(
                Own,
                own_properties::resume(host, budget, heap, next, result)
            );
        }
        Action::Value(kind) => kind,
        Action::Tag(next) => {
            return invoke!(Tag, object_tag::resume(host, budget, heap, next, result));
        }
    };
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(error) => {
            heap.check_value(error)?;
            return Ok(Complete(BuiltinStep::Throw(error)));
        }
    };
    heap.check_value(value)?;
    match use_value {
        Returned::Return => Ok(Complete(Return(value))),
        Returned::InvokeToString => invoke(heap, value, call.receiver),
    }
}

/// Box the destination once. Capture a source's own keys only after all
/// effects of the preceding source have completed.
async fn assign<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    resumed: Option<(Assignment, Result<Value, Value>)>,
) -> Result<CallStep<Assignment>, Fault<H::Error>>
where
    H: HeapHost,
{
    let (mut next, mut step) = if let Some((state, returned)) = resumed {
        let step = pin!(copy_properties::resume(
            host, budget, heap, state.copy, returned
        ))
        .await?;
        (state.next, step)
    } else {
        let Some(target) = pin!(to_object(host, budget, heap, call.arg(0))).await? else {
            return Ok(Complete(TYPE_ERROR));
        };
        (1, Complete(Return(Value::Object(target))))
    };
    loop {
        let Complete(Return(target)) = step else {
            return Ok(step.map_resume(|copy| Assignment { next, copy }));
        };
        let Some(source) = call.args.get(next) else {
            return Ok(Complete(Return(target)));
        };
        budget.charge(host, Resource::Fuel, 1)?;
        next = next.checked_add(1).ok_or(Fault::Overflow)?;
        step = pin!(copy_properties::assign(host, budget, heap, target, *source)).await?;
    }
}

async fn locale_string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let name = b"toString".map(u16::from);
    let Some(target) = pin!(access::named_v(host, budget, heap, receiver, &name)).await? else {
        return Ok(Complete(TYPE_ERROR));
    };
    // Invoke uses GetV, preserving the original receiver for both calls.
    match target {
        Get::Value(target) => invoke(heap, target, receiver),
        Get::Getter(callee) => Ok(CallStep::Call {
            callee,
            receiver,
            args: Arguments::None,
            resume: Resume(Action::Value(Returned::InvokeToString)),
        }),
    }
}

fn invoke<H>(
    heap: &Heap<H>,
    target: Value,
    receiver: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Value::Object(callee) = target
        && heap.kind(callee)?.is_callable()
    {
        return Ok(CallStep::Call {
            callee,
            receiver,
            args: Arguments::None,
            resume: Resume(Action::Value(Returned::Return)),
        });
    }
    Ok(Complete(TYPE_ERROR))
}
