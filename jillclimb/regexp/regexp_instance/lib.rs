//! Ordered, resumable construction and recompilation of regular expressions.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use coerce::to_boolean;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Intrinsic, RegExpMethod, WellKnownSymbol};
use policy::{Budget, Fault, Resource};
use regexp_get::immediate;
use regexp_host::PatternHost;
use regexp_slots::Target;
use regexp_steps::Op;
use to_object::{Prototype, get_prototype_from_constructor, prototype, prototype_value};
use value::{ObjectId, PropertyKey, StringId, Value};

pub use regexp_get::{get_flags, read};
pub use regexp_slots::{LastIndex, PatternSource, create, fault};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const PROTOTYPE: Intrinsic = Intrinsic::RegExpPrototype;

/// Only realm-local values and the next operation cross a guest call.
#[derive(Clone, Copy, Debug)]
pub struct Resume(After);

#[derive(Clone, Copy, Debug)]
enum After {
    Get(Construction, ObjectId, Member),
    Text(Operands, Field, regexp_steps::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Construction {
    source: Value,
    flags: Value,
    new_target: Option<ObjectId>,
}

impl Construction {
    fn pattern<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        id: ObjectId,
        matched: bool,
    ) -> Result<Next, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match pattern(host, budget, heap, id, matched)? {
            Pattern::Original(source, flags) => {
                self.source = Value::String(source);
                if matches!(self.flags, Value::Undefined) {
                    self.flags = Value::String(flags);
                }
            }
            Pattern::Public(get) => return Ok(Next::Read(id, Member::Source, get)),
            Pattern::Ordinary => {}
        }
        self.prototype(host, budget, heap)
    }

    fn prototype<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Next, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Some(id) = self.new_target else {
            return Ok(Next::Initialize(Target::Fresh(heap.intrinsic(PROTOTYPE)?)));
        };
        Ok(match prototype(host, budget, heap, id, PROTOTYPE)? {
            Prototype::Getter(callee) => Next::Read(id, Member::Prototype, Get::Getter(callee)),
            Prototype::Ready(proto) => Next::Initialize(Target::Fresh(proto)),
        })
    }

    fn after<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        id: ObjectId,
        member: Member,
        value: Value,
    ) -> Result<Next, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match member {
            Member::Match => {
                let matched = is_match(heap, id, value)?;
                if matched && self.new_target.is_none() && matches!(self.flags, Value::Undefined) {
                    let get =
                        access::named(host, budget, heap, id, &b"constructor".map(u16::from))?;
                    return Ok(Next::Read(id, Member::Constructor, get));
                }
                self.pattern(host, budget, heap, id, matched)
            }
            Member::Constructor => {
                let active = heap.intrinsic(Intrinsic::RegExp)?;
                if value.same_value(Value::Object(active)) {
                    return Ok(Next::Identity(id));
                }
                self.pattern(host, budget, heap, id, true)
            }
            Member::Source => {
                self.source = value;
                if matches!(self.flags, Value::Undefined) {
                    let get = access::named(host, budget, heap, id, &b"flags".map(u16::from))?;
                    return Ok(Next::Read(id, Member::Flags, get));
                }
                self.prototype(host, budget, heap)
            }
            Member::Flags => {
                self.flags = value;
                self.prototype(host, budget, heap)
            }
            Member::Prototype => {
                let proto = prototype_value(heap, value, PROTOTYPE)?;
                Ok(Next::Initialize(Target::Fresh(proto)))
            }
        }
    }

    async fn drive<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut next: Next,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + PatternHost,
    {
        loop {
            budget.charge(host, Resource::Fuel, 1)?;
            match next {
                Next::Identity(id) => {
                    return Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(id))));
                }
                Next::Read(id, member, Get::Getter(callee)) => {
                    return Ok(CallStep::Call {
                        callee,
                        receiver: Value::Object(id),
                        args: Arguments::None,
                        resume: Resume(After::Get(self, id, member)),
                    });
                }
                Next::Read(id, member, Get::Value(value)) => {
                    next = self.after(host, budget, heap, id, member, value)?;
                }
                Next::Initialize(target) => {
                    let operands = Operands {
                        target,
                        source: provided(self.source),
                        flags: provided(self.flags),
                    };
                    return pin!(operands.convert(host, budget, heap, Some(Field::Source))).await;
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Member {
    Match,
    Constructor,
    Source,
    Flags,
    Prototype,
}

enum Next {
    Read(ObjectId, Member, Get),
    Identity(ObjectId),
    Initialize(Target),
}

/// An undefined operand defaults to empty. An object whose conversion
/// produces undefined contributes the text "undefined" instead.
#[derive(Clone, Copy, Debug)]
struct Operands {
    target: Target,
    source: Option<Value>,
    flags: Option<Value>,
}

impl Operands {
    const fn at(&mut self, field: Field) -> &mut Option<Value> {
        match field {
            Field::Source => &mut self.source,
            Field::Flags => &mut self.flags,
        }
    }

    async fn convert<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut next: Option<Field>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + PatternHost,
    {
        while let Some(field) = next {
            if let Some(value) = *self.at(field) {
                let step = pin!(regexp_steps::begin(host, budget, heap, Op::Text(value))).await?;
                let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                    return Ok(step.map_resume(|state| Resume(After::Text(self, field, state))));
                };
                *self.at(field) = Some(value);
            }
            next = field.next();
        }
        let step = pin!(
            self.target
                .initialize(host, budget, heap, self.source, self.flags)
        )
        .await?;
        Ok(CallStep::Complete(step))
    }
}

#[derive(Clone, Copy, Debug)]
enum Field {
    Source,
    Flags,
}

impl Field {
    const fn next(self) -> Option<Self> {
        match self {
            Self::Source => Some(Self::Flags),
            Self::Flags => None,
        }
    }
}

enum Pattern {
    Original(StringId, StringId),
    Public(Get),
    Ordinary,
}

fn pattern<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    id: ObjectId,
    matched: bool,
) -> Result<Pattern, Fault<H::Error>>
where
    H: HeapHost,
{
    if let ObjectKind::RegExp { source, flags } = heap.kind(id)? {
        return Ok(Pattern::Original(source, flags));
    }
    if matched {
        return Ok(Pattern::Public(access::named(
            host,
            budget,
            heap,
            id,
            &b"source".map(u16::from),
        )?));
    }
    Ok(Pattern::Ordinary)
}

fn match_property<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    id: ObjectId,
) -> Result<Get, Fault<H::Error>>
where
    H: HeapHost,
{
    let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Match)?);
    access::get(host, budget, heap, id, key)
}

fn is_match<H>(heap: &Heap<H>, id: ObjectId, value: Value) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    if matches!(value, Value::Undefined) {
        return Ok(matches!(heap.kind(id)?, ObjectKind::RegExp { .. }));
    }
    to_boolean(heap, value)
}

/// Begin construction or Annex B recompilation.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: RegExpMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + PatternHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let mut state = Construction {
        source: call.arg(0),
        flags: call.arg(1),
        new_target: call.new_target,
    };
    let next = if method == RegExpMethod::Constructor {
        if let Value::Object(id) = state.source {
            Next::Read(id, Member::Match, match_property(host, budget, heap, id)?)
        } else {
            state.prototype(host, budget, heap)?
        }
    } else if method == RegExpMethod::Compile {
        let Value::Object(id) = call.receiver else {
            return Ok(CallStep::Complete(TYPE_ERROR));
        };
        if !matches!(heap.kind(id)?, ObjectKind::RegExp { .. }) {
            return Ok(CallStep::Complete(TYPE_ERROR));
        }
        // Annex B inspects internal slots without getting Symbol.match.
        if let Value::Object(pattern) = state.source
            && let ObjectKind::RegExp { source, flags } = heap.kind(pattern)?
        {
            if !matches!(state.flags, Value::Undefined) {
                return Ok(CallStep::Complete(TYPE_ERROR));
            }
            state.source = Value::String(source);
            state.flags = Value::String(flags);
        }
        Next::Initialize(Target::Recompile(id))
    } else {
        return Err(Fault::InvalidState);
    };
    pin!(state.drive(host, budget, heap, next)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + PatternHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(v) => v,
        Err(e) => return Ok(CallStep::Complete(BuiltinStep::Throw(e))),
    };
    heap.check_value(value)?;
    match resume.0 {
        After::Get(mut state, id, member) => {
            let next = state.after(host, budget, heap, id, member, value)?;
            pin!(state.drive(host, budget, heap, next)).await
        }
        After::Text(mut operands, field, state) => {
            let step = pin!(regexp_steps::resume(host, budget, heap, state, Ok(value))).await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|state| Resume(After::Text(operands, field, state))));
            };
            *operands.at(field) = Some(value);
            pin!(operands.convert(host, budget, heap, field.next())).await
        }
    }
}

pub async fn constructor<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + PatternHost,
{
    immediate(pin!(begin(host, budget, heap, RegExpMethod::Constructor, call)).await?)
}

pub async fn compile<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + PatternHost,
{
    immediate(pin!(begin(host, budget, heap, RegExpMethod::Compile, call)).await?)
}

/// Direct native clones supply their own flags. Leave getters to the
/// resumable path before anything has been published.
pub fn clone_arguments<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    receiver: ObjectId,
    target: ObjectId,
) -> Result<(ObjectId, Value), Fault<H::Error>>
where
    H: HeapHost,
{
    let Get::Value(matcher) = match_property(host, budget, heap, receiver)? else {
        return Err(Fault::Unsupported);
    };
    let matched = is_match(heap, receiver, matcher)?;
    let source = match pattern(host, budget, heap, receiver, matched)? {
        Pattern::Original(source, _) => Value::String(source),
        Pattern::Public(Get::Value(value)) => value,
        Pattern::Public(Get::Getter(_)) => return Err(Fault::Unsupported),
        Pattern::Ordinary => Value::Object(receiver),
    };
    let prototype = get_prototype_from_constructor(host, budget, heap, target, PROTOTYPE)?;
    Ok((prototype, source))
}

/// Strictly assign +0 to a possibly inherited or absent `lastIndex`.
/// Even on an ordinary object a symbol method can perform this write
/// before `RegExpExec` throws for missing internal slots.
pub async fn reset<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
) -> Result<bool, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(regexp_steps::begin(
        host,
        budget,
        heap,
        Op::SetIndex(id, Value::Number(0.0))
    ))
    .await?;
    match immediate(step)? {
        BuiltinStep::Return(Value::Undefined) => Ok(true),
        BuiltinStep::Error(ErrorKind::Type) => Ok(false),
        BuiltinStep::Return(_) | BuiltinStep::Error(_) | BuiltinStep::Throw(_) => {
            Err(Fault::InvalidState)
        }
    }
}

const fn provided(value: Value) -> Option<Value> {
    if matches!(value, Value::Undefined) {
        None
    } else {
        Some(value)
    }
}
