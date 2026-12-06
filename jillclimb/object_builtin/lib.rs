//! ECMA-262 native methods of the realm's Object constructor and prototype.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use call::BuiltinStep::Return;
use call::CallStep::Complete;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use coerce::to_property_key;
use descriptor_value::Definition;
use heap::{Heap, HeapHost, Integrity, ObjectKind};
use intrinsic::{Intrinsic, ObjectMethod, WellKnownSymbol};
use own_properties::{Properties, own_properties};
use policy::{Budget, Fault, Resource};
use property::{Change, Kind, Partial};
use to_object::{get_prototype_from_constructor, to_object};
use value::{PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// Opaque state retained by the calling guest frame.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Action);

#[derive(Clone, Copy, Debug)]
enum Action {
    Return,
    InvokeToString,
    Tag(&'static str),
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
    let Complete(step) = pin!(begin(host, budget, heap, method, call)).await? else {
        return Err(Fault::Unsupported);
    };
    Ok(step)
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
    budget.check(host)?;
    if call.new_target.is_some() && method != ObjectMethod::Constructor {
        return Ok(Complete(TYPE_ERROR));
    }
    let arg = call.arg(0);
    let step = match method {
        ObjectMethod::Constructor => pin!(construct(host, budget, heap, call)).await,
        ObjectMethod::Create => {
            let prototype = if let Value::Object(id) = arg {
                Some(id)
            } else if matches!(arg, Value::Null) {
                None
            } else {
                return Ok(Complete(TYPE_ERROR));
            };
            if matches!(call.arg(1), Value::Null) {
                return Ok(Complete(TYPE_ERROR));
            }
            if !matches!(call.arg(1), Value::Undefined) {
                // TODO(anp) stage the descriptor list for ObjectDefineProperties.
                return Err(Fault::Unsupported);
            }
            pin!(heap.reserve(host, budget, 1, 0)).await?;
            let object = heap.create_object(host, budget, ObjectKind::Ordinary, prototype)?;
            Ok(Return(Value::Object(object)))
        }
        ObjectMethod::Is => Ok(Return(Value::Boolean(arg.same_value(call.arg(1))))),
        ObjectMethod::IsExtensible => {
            let extensible = if let Value::Object(id) = arg {
                heap.extensible(id)?
            } else {
                false
            };
            Ok(Return(Value::Boolean(extensible)))
        }
        ObjectMethod::PreventExtensions => {
            if let Value::Object(id) = arg {
                heap.prevent_extensions(host, budget, id)?;
            }
            Ok(Return(arg))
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
            Ok(Return(arg))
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
            Ok(Return(Value::Boolean(holds)))
        }
        ObjectMethod::GetPrototypeOf | ObjectMethod::ProtoGet | ObjectMethod::ValueOf => {
            let target = if method == ObjectMethod::GetPrototypeOf {
                arg
            } else {
                call.receiver
            };
            let Some(id) = pin!(to_object(host, budget, heap, target)).await? else {
                return Ok(Complete(TYPE_ERROR));
            };
            if method == ObjectMethod::ValueOf {
                return Ok(Complete(Return(Value::Object(id))));
            }
            Ok(Return(
                heap.prototype(id)?.map_or(Value::Null, Value::Object),
            ))
        }
        ObjectMethod::SetPrototypeOf | ObjectMethod::ProtoSet => {
            set_prototype(host, budget, heap, method, call)
        }
        ObjectMethod::IsPrototypeOf => {
            let Value::Object(mut current) = arg else {
                return Ok(Complete(Return(Value::Boolean(false))));
            };
            let Some(prototype) = pin!(to_object(host, budget, heap, call.receiver)).await? else {
                return Ok(Complete(TYPE_ERROR));
            };
            while let Some(parent) = heap.prototype(current)? {
                budget.charge(host, Resource::Fuel, 1)?;
                if parent == prototype {
                    return Ok(Complete(Return(Value::Boolean(true))));
                }
                current = parent;
            }
            Ok(Return(Value::Boolean(false)))
        }
        ObjectMethod::HasOwn
        | ObjectMethod::HasOwnProperty
        | ObjectMethod::PropertyIsEnumerable
        | ObjectMethod::GetOwnPropertyDescriptor => {
            pin!(query(host, budget, heap, method, call)).await
        }
        ObjectMethod::DefineProperty => pin!(define_property(host, budget, heap, call)).await,
        ObjectMethod::DefineGetter
        | ObjectMethod::DefineSetter
        | ObjectMethod::LookupGetter
        | ObjectMethod::LookupSetter => {
            pin!(legacy_accessor(host, budget, heap, method, call)).await
        }
        ObjectMethod::ToString | ObjectMethod::ToLocaleString => {
            return pin!(object_string(host, budget, heap, method, call.receiver)).await;
        }
        ObjectMethod::GetOwnPropertyNames => {
            pin!(own_properties(host, budget, heap, arg, Properties::Names)).await
        }
        ObjectMethod::GetOwnPropertySymbols => {
            pin!(own_properties(host, budget, heap, arg, Properties::Symbols)).await
        }
        ObjectMethod::GetOwnPropertyDescriptors => {
            pin!(own_properties(
                host,
                budget,
                heap,
                arg,
                Properties::Descriptors
            ))
            .await
        }
        ObjectMethod::Keys => pin!(own_properties(host, budget, heap, arg, Properties::Keys)).await,
        ObjectMethod::Entries => {
            pin!(own_properties(host, budget, heap, arg, Properties::Entries)).await
        }
        ObjectMethod::Values => {
            pin!(own_properties(host, budget, heap, arg, Properties::Values)).await
        }
        // TODO(anp) support multi-property mutations and resumable guest operations.
        ObjectMethod::Assign
        | ObjectMethod::DefineProperties
        | ObjectMethod::FromEntries
        | ObjectMethod::GroupBy => Err(Fault::Unsupported),
    }?;
    Ok(Complete(step))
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
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(error) => {
            heap.check_value(error)?;
            return Ok(Complete(BuiltinStep::Throw(error)));
        }
    };
    heap.check_value(value)?;
    match state.0 {
        Action::Return => Ok(Complete(Return(value))),
        Action::InvokeToString => invoke(heap, value, call.receiver),
        Action::Tag(fallback) => pin!(tag_string(host, budget, heap, value, fallback)).await,
    }
}

async fn construct<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = if let Some(target) = call.new_target
        && target != heap.intrinsic(Intrinsic::Object)?
    {
        get_prototype_from_constructor(host, budget, heap, target, Intrinsic::ObjectPrototype)?
    } else if let Some(object) = pin!(to_object(host, budget, heap, call.arg(0))).await? {
        return Ok(Return(Value::Object(object)));
    } else {
        heap.intrinsic(Intrinsic::ObjectPrototype)?
    };
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let id = heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
    Ok(Return(Value::Object(id)))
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

async fn query<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ObjectMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    // Static methods coerce the object first. The two prototype methods
    // coerce the key before checking for a nullish receiver.
    let (object, key) = if matches!(
        method,
        ObjectMethod::HasOwn | ObjectMethod::GetOwnPropertyDescriptor
    ) {
        let Some(object) = pin!(to_object(host, budget, heap, call.arg(0))).await? else {
            return Ok(TYPE_ERROR);
        };
        (
            object,
            pin!(to_property_key(host, budget, heap, call.arg(1))).await?,
        )
    } else {
        let key = pin!(to_property_key(host, budget, heap, call.arg(0))).await?;
        let Some(object) = pin!(to_object(host, budget, heap, call.receiver)).await? else {
            return Ok(TYPE_ERROR);
        };
        (object, key)
    };
    if method == ObjectMethod::GetOwnPropertyDescriptor {
        let result = pin!(descriptor_value::get_own(host, budget, heap, object, key)).await?;
        return Ok(Return(result));
    }
    let own = heap.own(host, budget, object, key)?;
    if method == ObjectMethod::PropertyIsEnumerable {
        return Ok(Return(Value::Boolean(own.is_some_and(|d| d.enumerable))));
    }
    Ok(Return(Value::Boolean(own.is_some())))
}

async fn define_property<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(object) = call.arg(0) else {
        return Ok(TYPE_ERROR);
    };
    let key = pin!(to_property_key(host, budget, heap, call.arg(1))).await?;
    Ok(
        match pin!(descriptor_value::define(
            host,
            budget,
            heap,
            object,
            key,
            call.arg(2)
        ))
        .await?
        {
            Definition::Applied => Return(Value::Object(object)),
            Definition::Rejected => TYPE_ERROR,
            Definition::Error(error) => BuiltinStep::Error(error),
        },
    )
}

async fn legacy_accessor<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ObjectMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(object) = pin!(to_object(host, budget, heap, call.receiver)).await? else {
        return Ok(TYPE_ERROR);
    };
    if matches!(
        method,
        ObjectMethod::DefineGetter | ObjectMethod::DefineSetter
    ) {
        let Value::Object(function) = call.arg(1) else {
            return Ok(TYPE_ERROR);
        };
        if !heap.kind(function)?.is_callable() {
            return Ok(TYPE_ERROR);
        }
        let key = pin!(to_property_key(host, budget, heap, call.arg(0))).await?;
        let change = if method == ObjectMethod::DefineGetter {
            Change::Accessor {
                get: Some(Some(function)),
                set: None,
            }
        } else {
            Change::Accessor {
                get: None,
                set: Some(Some(function)),
            }
        };
        let descriptor = Partial {
            configurable: Some(true),
            enumerable: Some(true),
            change,
        };
        pin!(heap.reserve(host, budget, 1, 0)).await?;
        if !heap.define(host, budget, object, key, descriptor)? {
            return Ok(TYPE_ERROR);
        }
        return Ok(Return(Value::Undefined));
    }
    let key = pin!(to_property_key(host, budget, heap, call.arg(0))).await?;
    if let Some(property) = heap.lookup(host, budget, object, key)?
        && let Kind::Accessor { get, set } = property.kind
    {
        let function = if method == ObjectMethod::LookupGetter {
            get
        } else {
            set
        };
        return Ok(Return(function.map_or(Value::Undefined, Value::Object)));
    }
    Ok(Return(Value::Undefined))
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
    let object = pin!(to_object(host, budget, heap, receiver)).await?;
    if method == ObjectMethod::ToLocaleString {
        let Some(object) = object else {
            return Ok(Complete(TYPE_ERROR));
        };
        let Some(name) = heap.find(host, budget, &b"toString".map(u16::from))? else {
            return Ok(Complete(TYPE_ERROR));
        };
        // Invoke uses GetV, preserving the original receiver for both calls.
        return match access::get(host, budget, heap, object, PropertyKey::String(name))? {
            Get::Value(target) => invoke(heap, target, receiver),
            Get::Getter(callee) => Ok(CallStep::Call {
                callee,
                receiver,
                args: Arguments::None,
                resume: Resume(Action::InvokeToString),
            }),
        };
    }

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
                    resume: Resume(Action::Tag(fallback)),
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
            resume: Resume(Action::Return),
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
