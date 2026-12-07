//! ECMA-262 native methods of the realm's Object constructor and prototype.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::BuiltinStep::Return;
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, Integrity};
use jillclimb_intrinsic::ObjectMethod;
use jillclimb_object_definitions::Target;
use jillclimb_object_integrity::Request;
use jillclimb_own_properties::Properties;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_to_object::to_object;
use jillclimb_value::Value;

macro_rules! invoke {
    ($action:ident, $handler:expr) => {{
        let mut result = Err(Fault::InvalidState);
        pin!(jillclimb_call::wrap(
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
            | Action::Integrity(_)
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
    Prototype(jillclimb_object_prototype::Resume),
    Integrity(jillclimb_object_integrity::Resume),
    Value(Returned),
    Tag(jillclimb_object_tag::Resume),
    Property(jillclimb_object_property::Resume),
    Definitions(jillclimb_object_definitions::Resume),
    Own(jillclimb_own_properties::Resume),
    Iterable(jillclimb_object_iterable::Resume),
    Assign(Assignment),
}

/// An unpolled resume still owns the guest frame's temporary property list.
struct Pending<'a, H: HeapHost> {
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    state: Option<Resume>,
}

impl<H: HeapHost> Drop for Pending<'_, H> {
    fn drop(&mut self) {
        if let Some(state) = self.state.take()
            && state.abandon(self.budget, self.heap).is_err()
        {
            self.budget.invalidate();
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Assignment {
    next: usize,
    copy: jillclimb_copy_properties::Resume,
}

#[derive(Clone, Copy, Debug)]
enum Returned {
    Return,
    InvokeToString,
}

enum Operation {
    Prototype,
    Integrity(Request),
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
    budget.check(host)?;
    match prepare(method, call) {
        Operation::Integrity(request) => {
            let step = request.begin(host, budget, heap, call.arg(0))?;
            Ok(step.map_resume(|next| Resume(Action::Integrity(next))))
        }
        Operation::Prototype => invoke!(
            Prototype,
            jillclimb_object_prototype::begin(host, budget, heap, method, call)
        ),
        Operation::Assign => invoke!(Assign, assign(host, budget, heap, call, None)),
        Operation::Property => invoke!(
            Property,
            jillclimb_object_property::begin(host, budget, heap, method, call)
        ),
        Operation::Iterable => invoke!(
            Iterable,
            jillclimb_object_iterable::begin(host, budget, heap, method, call)
        ),
        Operation::Done(outcome) => Ok(Complete(outcome)),
        Operation::Tag => invoke!(
            Tag,
            jillclimb_object_tag::begin(host, budget, heap, call.receiver)
        ),
        Operation::LocaleString => pin!(locale_string(host, budget, heap, call.receiver)).await,
        Operation::Own(selection) => invoke!(
            Own,
            jillclimb_own_properties::begin(host, budget, heap, call.arg(0), selection)
        ),
        Operation::Definitions(target) => invoke!(
            Definitions,
            jillclimb_object_definitions::begin(host, budget, heap, target, call.arg(1))
        ),
    }
}

fn prepare(method: ObjectMethod, call: Call<'_>) -> Operation {
    if call.new_target.is_some() && method != ObjectMethod::Constructor {
        return Operation::Done(TYPE_ERROR);
    }
    let arg = call.arg(0);
    match method {
        ObjectMethod::Create => {
            let prototype = if let Value::Object(id) = arg {
                Some(id)
            } else if matches!(arg, Value::Null) {
                None
            } else {
                return Operation::Done(TYPE_ERROR);
            };
            Operation::Definitions(Target::Create(prototype))
        }
        ObjectMethod::DefineProperties => {
            let Value::Object(object) = arg else {
                return Operation::Done(TYPE_ERROR);
            };
            Operation::Definitions(Target::Existing(object))
        }
        ObjectMethod::Is => Operation::Done(Return(Value::Boolean(arg.same_value(call.arg(1))))),
        ObjectMethod::IsExtensible => Operation::Integrity(Request::IsExtensible),
        ObjectMethod::PreventExtensions => Operation::Integrity(Request::Prevent),
        ObjectMethod::Seal => Operation::Integrity(Request::Set(Integrity::Sealed)),
        ObjectMethod::Freeze => Operation::Integrity(Request::Set(Integrity::Frozen)),
        ObjectMethod::IsSealed => Operation::Integrity(Request::Test(Integrity::Sealed)),
        ObjectMethod::IsFrozen => Operation::Integrity(Request::Test(Integrity::Frozen)),
        ObjectMethod::Constructor
        | ObjectMethod::GetPrototypeOf
        | ObjectMethod::SetPrototypeOf
        | ObjectMethod::ProtoGet
        | ObjectMethod::ProtoSet
        | ObjectMethod::IsPrototypeOf
        | ObjectMethod::ValueOf => Operation::Prototype,
        ObjectMethod::HasOwn
        | ObjectMethod::HasOwnProperty
        | ObjectMethod::PropertyIsEnumerable
        | ObjectMethod::GetOwnPropertyDescriptor
        | ObjectMethod::DefineProperty
        | ObjectMethod::DefineGetter
        | ObjectMethod::DefineSetter
        | ObjectMethod::LookupGetter
        | ObjectMethod::LookupSetter => Operation::Property,
        ObjectMethod::ToString => Operation::Tag,
        ObjectMethod::ToLocaleString => Operation::LocaleString,
        ObjectMethod::GetOwnPropertyNames => Operation::Own(Properties::Names),
        ObjectMethod::GetOwnPropertySymbols => Operation::Own(Properties::Symbols),
        ObjectMethod::GetOwnPropertyDescriptors => Operation::Own(Properties::Descriptors),
        ObjectMethod::Keys => Operation::Own(Properties::Keys),
        ObjectMethod::Entries => Operation::Own(Properties::Entries),
        ObjectMethod::Values => Operation::Own(Properties::Values),
        ObjectMethod::Assign => Operation::Assign,
        ObjectMethod::FromEntries | ObjectMethod::GroupBy => Operation::Iterable,
    }
}

pub fn resume<'a, H>(
    host: &H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    state: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    let pending = Pending {
        budget,
        heap,
        state: Some(state),
    };
    advance(host, pending, call, result)
}

async fn advance<H>(
    host: &H,
    mut pending: Pending<'_, H>,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    // Each delegate takes ownership of its list before it can suspend.
    let state = pending.state.take().ok_or(Fault::InvalidState)?;
    let budget = &mut *pending.budget;
    let heap = &mut *pending.heap;
    let use_value = match state.0 {
        Action::Integrity(next) => {
            return invoke!(
                Integrity,
                jillclimb_object_integrity::resume(host, budget, heap, next, result)
            );
        }
        Action::Prototype(next) => {
            return invoke!(
                Prototype,
                jillclimb_object_prototype::resume(host, budget, heap, next, result)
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
                jillclimb_object_property::resume(host, budget, heap, next, call, result)
            );
        }
        Action::Iterable(next) => {
            return invoke!(
                Iterable,
                jillclimb_object_iterable::resume(host, budget, heap, next, call, result)
            );
        }
        Action::Definitions(next) => {
            return invoke!(
                Definitions,
                jillclimb_object_definitions::resume(host, budget, heap, next, result)
            );
        }
        Action::Own(next) => {
            return invoke!(
                Own,
                jillclimb_own_properties::resume(host, budget, heap, next, result)
            );
        }
        Action::Value(kind) => kind,
        Action::Tag(next) => {
            return invoke!(
                Tag,
                jillclimb_object_tag::resume(host, budget, heap, next, result)
            );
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
        let step = pin!(jillclimb_copy_properties::resume(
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
        step = pin!(jillclimb_copy_properties::assign(
            host, budget, heap, target, *source
        ))
        .await?;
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
    // Invoke uses GetV, preserving the original receiver for both calls.
    let step = pin!(jillclimb_proxy_trap::read_named_v(
        host, budget, heap, receiver, &name
    ))
    .await?;
    if let Complete(Return(target)) = step {
        invoke(heap, target, receiver)
    } else {
        Ok(step.map_resume(|()| Resume(Action::Value(Returned::InvokeToString))))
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
