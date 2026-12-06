//! ECMA-262 native methods of the realm's Object constructor and prototype.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use call::BuiltinStep::Return;
use call::CallStep::Complete;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, HeapHost, Integrity, ObjectKind};
use intrinsic::{Intrinsic, ObjectMethod, WellKnownSymbol};
use object_definitions::Target;
use own_properties::{Properties, own_properties};
use policy::{Budget, Fault, Resource};
use to_object::{Prototype, prototype, prototype_value, to_object};
use value::{ObjectId, PropertyKey, Value};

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
            Action::Value(_) | Action::Property(_) | Action::Iterable(_) => Ok(()),
            Action::Definitions(next) => next.abandon(budget, heap),
            Action::Enumerable(next) => next.abandon(budget, heap),
            Action::Assign(next) => next.copy.abandon(budget, heap),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Value(Returned),
    Property(object_property::Resume),
    Definitions(object_definitions::Resume),
    Enumerable(own_properties::Resume),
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
    Prototype,
    Return,
    InvokeToString,
    Tag(&'static str),
}

enum Operation {
    Construct,
    Assign,
    Property,
    Done(BuiltinStep),
    Immediate(Immediate),
    Definitions(Target),
    Enumerable(Properties),
    Iterable,
    String,
}

enum Immediate {
    Prototype(Value),
    IsPrototypeOf(ObjectId),
    List(Properties),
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
        Operation::Construct => pin!(construct(host, budget, heap, call)).await,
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
        Operation::Immediate(op) => {
            let outcome = pin!(immediate(host, budget, heap, op, method, call)).await?;
            Ok(Complete(outcome))
        }
        Operation::String => pin!(object_string(host, budget, heap, method, call.receiver)).await,
        Operation::Enumerable(selection) => invoke!(
            Enumerable,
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
        ObjectMethod::Constructor => return Ok(Operation::Construct),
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
        ObjectMethod::GetPrototypeOf | ObjectMethod::ProtoGet | ObjectMethod::ValueOf => {
            let target = if method == ObjectMethod::GetPrototypeOf {
                arg
            } else {
                call.receiver
            };
            return Ok(Operation::Immediate(Immediate::Prototype(target)));
        }
        ObjectMethod::SetPrototypeOf | ObjectMethod::ProtoSet => {
            set_prototype(host, budget, heap, method, call)?
        }
        ObjectMethod::IsPrototypeOf => {
            if let Value::Object(id) = arg {
                return Ok(Operation::Immediate(Immediate::IsPrototypeOf(id)));
            }
            Return(Value::Boolean(false))
        }
        ObjectMethod::HasOwn
        | ObjectMethod::HasOwnProperty
        | ObjectMethod::PropertyIsEnumerable
        | ObjectMethod::GetOwnPropertyDescriptor
        | ObjectMethod::DefineProperty
        | ObjectMethod::DefineGetter
        | ObjectMethod::DefineSetter
        | ObjectMethod::LookupGetter
        | ObjectMethod::LookupSetter => return Ok(Operation::Property),
        ObjectMethod::ToString | ObjectMethod::ToLocaleString => return Ok(Operation::String),
        ObjectMethod::GetOwnPropertyNames => {
            return Ok(Operation::Immediate(Immediate::List(Properties::Names)));
        }
        ObjectMethod::GetOwnPropertySymbols => {
            return Ok(Operation::Immediate(Immediate::List(Properties::Symbols)));
        }
        ObjectMethod::GetOwnPropertyDescriptors => {
            return Ok(Operation::Immediate(Immediate::List(
                Properties::Descriptors,
            )));
        }
        ObjectMethod::Keys => return Ok(Operation::Immediate(Immediate::List(Properties::Keys))),
        ObjectMethod::Entries => return Ok(Operation::Enumerable(Properties::Entries)),
        ObjectMethod::Values => return Ok(Operation::Enumerable(Properties::Values)),
        ObjectMethod::Assign => return Ok(Operation::Assign),
        ObjectMethod::FromEntries | ObjectMethod::GroupBy => {
            return Ok(Operation::Iterable);
        }
    };
    Ok(Operation::Done(step))
}

async fn immediate<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    op: Immediate,
    method: ObjectMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    match op {
        Immediate::Prototype(target) => {
            let Some(id) = pin!(to_object(host, budget, heap, target)).await? else {
                return Ok(TYPE_ERROR);
            };
            if method == ObjectMethod::ValueOf {
                return Ok(Return(Value::Object(id)));
            }
            Ok(Return(
                heap.prototype(id)?.map_or(Value::Null, Value::Object),
            ))
        }
        Immediate::IsPrototypeOf(mut current) => {
            let Some(prototype) = pin!(to_object(host, budget, heap, call.receiver)).await? else {
                return Ok(TYPE_ERROR);
            };
            while let Some(parent) = heap.prototype(current)? {
                budget.charge(host, Resource::Fuel, 1)?;
                if parent == prototype {
                    return Ok(Return(Value::Boolean(true)));
                }
                current = parent;
            }
            Ok(Return(Value::Boolean(false)))
        }
        Immediate::List(selection) => {
            pin!(own_properties(host, budget, heap, call.arg(0), selection)).await
        }
    }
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
        Action::Enumerable(next) => {
            return invoke!(
                Enumerable,
                own_properties::resume(host, budget, heap, next, result)
            );
        }
        Action::Value(kind) => kind,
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
        Returned::Prototype => {
            let proto = prototype_value(heap, value, Intrinsic::ObjectPrototype)?;
            pin!(instance(host, budget, heap, proto)).await
        }
        Returned::Return => Ok(Complete(Return(value))),
        Returned::InvokeToString => invoke(heap, value, call.receiver),
        Returned::Tag(fallback) => pin!(tag_string(host, budget, heap, value, fallback)).await,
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

async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = if let Some(target) = call.new_target
        && target != heap.intrinsic(Intrinsic::Object)?
    {
        match prototype(host, budget, heap, target, Intrinsic::ObjectPrototype)? {
            Prototype::Ready(id) => id,
            Prototype::Getter(callee) => {
                return Ok(CallStep::Call {
                    receiver: Value::Object(target),
                    callee,
                    args: Arguments::None,
                    resume: Resume(Action::Value(Returned::Prototype)),
                });
            }
        }
    } else if let Some(object) = pin!(to_object(host, budget, heap, call.arg(0))).await? {
        return Ok(Complete(Return(Value::Object(object))));
    } else {
        heap.intrinsic(Intrinsic::ObjectPrototype)?
    };
    pin!(instance(host, budget, heap, prototype)).await
}

async fn instance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    prototype: ObjectId,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let id = heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
    Ok(Complete(Return(Value::Object(id))))
}

fn set_prototype<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ObjectMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let legacy = method == ObjectMethod::ProtoSet;
    let (target, proto, result) = if legacy {
        (call.receiver, call.arg(0), Value::Undefined)
    } else {
        (call.arg(0), call.arg(1), call.arg(0))
    };
    if matches!(target, Value::Undefined | Value::Null) {
        return Ok(TYPE_ERROR);
    }
    let prototype = if let Value::Object(id) = proto {
        Some(id)
    } else if matches!(proto, Value::Null) {
        None
    } else {
        return Ok(if legacy { Return(result) } else { TYPE_ERROR });
    };
    if let Value::Object(id) = target
        && !heap.set_prototype(host, budget, id, prototype)?
    {
        return Ok(TYPE_ERROR);
    }
    Ok(Return(result))
}

async fn object_string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ObjectMethod,
    receiver: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if method == ObjectMethod::ToLocaleString {
        let name = b"toString".map(u16::from);
        let Some(target) = pin!(access::named_v(host, budget, heap, receiver, &name)).await? else {
            return Ok(Complete(TYPE_ERROR));
        };
        // Invoke uses GetV, preserving the original receiver for both calls.
        return match target {
            Get::Value(target) => invoke(heap, target, receiver),
            Get::Getter(callee) => Ok(CallStep::Call {
                callee,
                receiver,
                args: Arguments::None,
                resume: Resume(Action::Value(Returned::InvokeToString)),
            }),
        };
    }

    let object = pin!(to_object(host, budget, heap, receiver)).await?;
    let (tag, fallback) = if let Some(object) = object {
        let fallback = builtin_tag(heap.kind(object)?);
        let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::ToStringTag)?);
        match access::get(host, budget, heap, object, key)? {
            Get::Value(value) => (value, fallback),
            Get::Getter(callee) => {
                return Ok(CallStep::Call {
                    callee,
                    receiver: Value::Object(object),
                    args: Arguments::None,
                    resume: Resume(Action::Value(Returned::Tag(fallback))),
                });
            }
        }
    } else if matches!(receiver, Value::Undefined) {
        (Value::Undefined, "[object Undefined]")
    } else {
        (Value::Undefined, "[object Null]")
    };
    pin!(tag_string(host, budget, heap, tag, fallback)).await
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

async fn tag_string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
    fallback: &'static str,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::String(tag) = value else {
        pin!(heap.reserve(host, budget, 1, fallback.len())).await?;
        return Ok(Complete(Return(Value::String(
            heap.intern_str(host, budget, fallback)?,
        ))));
    };
    let count = heap
        .string(tag)?
        .len()
        .checked_add("[object ]".len())
        .ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, budget, 1, count)).await?;
    let id = heap.create_string(host, budget, count, |strings, output, budget| {
        let text = strings.get(tag).ok_or(Fault::InvalidState)?;
        let mut dest = output.iter_mut();
        for unit in "[object "
            .encode_utf16()
            .chain(text.iter().copied())
            .chain("]".encode_utf16())
        {
            budget.charge(host, Resource::Fuel, 1)?;
            *dest.next().ok_or(Fault::Capacity)? = unit;
        }
        if dest.next().is_some() {
            return Err(Fault::InvalidState);
        }
        Ok(count)
    })?;
    Ok(Complete(Return(Value::String(id))))
}

const fn builtin_tag(kind: ObjectKind) -> &'static str {
    if kind.is_callable() {
        "[object Function]"
    } else if matches!(kind, ObjectKind::Array { .. }) {
        "[object Array]"
    } else if matches!(kind, ObjectKind::Arguments { .. }) {
        "[object Arguments]"
    } else if matches!(kind, ObjectKind::Boolean(_)) {
        "[object Boolean]"
    } else if matches!(kind, ObjectKind::Error) {
        "[object Error]"
    } else if matches!(kind, ObjectKind::Number(_)) {
        "[object Number]"
    } else if matches!(kind, ObjectKind::String(_)) {
        "[object String]"
    } else if matches!(kind, ObjectKind::Date(_)) {
        "[object Date]"
    } else if matches!(kind, ObjectKind::RegExp { .. }) {
        "[object RegExp]"
    } else {
        "[object Object]"
    }
}
