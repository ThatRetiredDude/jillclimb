//! ECMA-262 native methods of the realm's Object constructor and prototype.
#![no_std]

use core::pin::pin;

use jillclimb_call::BuiltinStep::Return;
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, Integrity, PendingGetter};
use jillclimb_intrinsic::ObjectMethod;
use jillclimb_key_scope::{KeyOwner, Pending, Retained};
use jillclimb_object_definitions::Target;
use jillclimb_object_integrity::Request;
use jillclimb_own_properties::Properties;
use jillclimb_policy::{Budget, Fault};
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
    pub fn preserves_throw<H>(&self, heap: &Heap<H>) -> bool
    where
        H: HeapHost,
    {
        matches!(&self.0, Action::Iterable(next) if next.preserves_throw(heap))
    }

    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.retained().abandon(budget, heap)
    }
}

impl KeyOwner for Resume {
    fn retained(&self) -> Retained {
        match &self.0 {
            Action::Value(next) => Retained::pending(next.owner()),
            Action::Tag(next) => Retained::pending(next.owner()),
            Action::Prototype(next) => Retained::pending(next.owner()),
            Action::Property(next) => Retained::pending(next.owner()),
            Action::Iterable(next) => Retained::pending(next.owner()),
            Action::Integrity(next) => next.retained(),
            Action::Definitions(next) => next.retained(),
            Action::Own(next) => next.retained(),
            Action::Assign(next) => next.copy.retained(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Prototype(jillclimb_object_prototype::Resume),
    Integrity(jillclimb_object_integrity::Resume),
    Value(PendingGetter<Returned>),
    Tag(jillclimb_object_tag::Resume),
    Property(jillclimb_object_property::Resume),
    Definitions(jillclimb_object_definitions::Resume),
    Own(jillclimb_own_properties::Resume),
    Iterable(jillclimb_object_iterable::Resume),
    Assign(Assignment),
}

#[derive(Clone, Copy, Debug)]
struct Assignment {
    sources: Sources,
    copy: jillclimb_copy_properties::Resume,
}

/// A later getter can change properties of a not-yet-visited object.
/// Keep the object, not its keys. Only a variadic tail needs frame slots.
#[derive(Clone, Copy, Debug)]
enum Sources {
    Last(Option<Value>),
    Frame { next: usize, count: usize },
}

impl Sources {
    fn new<E>(args: &[Value], next: usize) -> Result<Self, Fault<E>> {
        Ok(match args.get(next..).ok_or(Fault::InvalidState)? {
            [] => Self::Last(None),
            [last] => Self::Last(Some(*last)),
            _ => Self::Frame {
                next,
                count: args.len(),
            },
        })
    }

    fn take<E>(&mut self, args: &[Value]) -> Result<Option<Value>, Fault<E>> {
        match self {
            Self::Last(last) => Ok(last.take()),
            Self::Frame { next, .. } => {
                let source = args.get(*next).copied().ok_or(Fault::InvalidState)?;
                *self = Self::new(args, next.checked_add(1).ok_or(Fault::Overflow)?)?;
                Ok(Some(source))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Returned {
    Return,
    InvokeToString(Value),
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
    heap.check_payer(budget)?;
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
        Operation::Assign => invoke!(Assign, assign(host, budget, heap, call.args, None)),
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

/// Only Object.assign reads the remaining arguments after a guest call.
pub fn resume<'a, H>(
    host: &H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    state: Resume,
    args: &[Value],
    result: Result<Value, Value>,
) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    let pending = Pending::new(state, budget, heap);
    advance(host, pending, args, result)
}

async fn advance<H>(
    host: &H,
    pending: Pending<'_, H, Resume>,
    args: &[Value],
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    // Each delegate takes ownership of its list before it can suspend.
    let (state, budget, heap) = pending.enter(|state, _, _| {
        if let Action::Assign(Assignment {
            sources: Sources::Frame { count, .. },
            ..
        }) = state.0
            && args.len() != count
        {
            return Err(Fault::InvalidState);
        }
        Ok(())
    })?;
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
                assign(host, budget, heap, args, Some((next, result)))
            );
        }
        Action::Property(next) => {
            return invoke!(
                Property,
                jillclimb_object_property::resume(host, budget, heap, next, result)
            );
        }
        Action::Iterable(next) => {
            return invoke!(
                Iterable,
                jillclimb_object_iterable::resume(host, budget, heap, next, result)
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
        Action::Value(kind) => kind.enter(heap)?,
        Action::Tag(next) => {
            return invoke!(
                Tag,
                jillclimb_object_tag::resume(host, budget, heap, next, result)
            );
        }
    };
    budget.charge_fuel(host, 1).await?;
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
        Returned::InvokeToString(receiver) => invoke(heap, value, receiver),
    }
}

/// Box the destination once. Capture a source's own keys only after all
/// effects of the preceding source have completed.
async fn assign<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    args: &[Value],
    resumed: Option<(Assignment, Result<Value, Value>)>,
) -> Result<CallStep<Assignment>, Fault<H::Error>>
where
    H: HeapHost,
{
    let (mut sources, mut step) = if let Some((state, returned)) = resumed {
        let step = pin!(jillclimb_copy_properties::resume(
            host, budget, heap, state.copy, returned
        ))
        .await?;
        (state.sources, step)
    } else {
        let first = args.first().copied().unwrap_or(Value::Undefined);
        let Some(target) = pin!(to_object(host, budget, heap, first)).await? else {
            return Ok(Complete(TYPE_ERROR));
        };
        (
            Sources::new(args, 1)?,
            Complete(Return(Value::Object(target))),
        )
    };
    loop {
        let Complete(Return(target)) = step else {
            return Ok(step.map_resume(|copy| Assignment { sources, copy }));
        };
        let Some(source) = sources.take(args)? else {
            return Ok(Complete(Return(target)));
        };
        budget.charge_fuel(host, 1).await?;
        step = pin!(jillclimb_copy_properties::assign(
            host, budget, heap, target, source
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
    match step {
        Complete(Return(target)) => invoke(heap, target, receiver),
        Complete(other) => Ok(Complete(other)),
        CallStep::Call { .. } | CallStep::Forward { .. } => {
            let next = heap.suspend_getter(Returned::InvokeToString(receiver))?;
            Ok(step.map_resume(|()| Resume(Action::Value(next))))
        }
    }
}

fn invoke<H>(
    heap: &mut Heap<H>,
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
            resume: Resume(Action::Value(heap.suspend_getter(Returned::Return)?)),
        });
    }
    Ok(Complete(TYPE_ERROR))
}
