//! Ordered, resumable construction and recompilation of regular expressions.
#![no_std]

use core::pin::pin;

use jillclimb_access::Get;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::to_boolean;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::{Intrinsic, RegExpMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_regexp_get::immediate;
use jillclimb_regexp_host::PatternAccess;
use jillclimb_regexp_slots::Target;
use jillclimb_regexp_steps::{Op, suspend};
use jillclimb_to_object::get_prototype_from_constructor;
use jillclimb_value::{ObjectId, PropertyKey, RealmId, StringId, Value};

pub use jillclimb_regexp_get::read;
pub use jillclimb_regexp_host::fault;
pub use jillclimb_regexp_slots::{LastIndex, MatchIndex, PatternSource, Rejection, create};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const PROTOTYPE: Intrinsic = Intrinsic::RegExpPrototype;

/// A guest call releases the heap borrow, so retain its identity with the operands.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<(RealmId, After)>);

impl Resume {
    fn suspend<H, R>(
        heap: &mut Heap<H>,
        step: CallStep<R>,
        after: impl FnOnce(R) -> After,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
        R: Copy,
    {
        let realm = heap.realm();
        suspend(heap, step, Self, |state| (realm, after(state)))
    }
}

#[derive(Clone, Copy, Debug)]
enum After {
    Get(Construction, ObjectId, Member),
    Prototype(Construction, jillclimb_constructor_prototype::Lookup),
    Text(Operands, Field, jillclimb_regexp_steps::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Construction {
    source: Value,
    flags: Value,
    new_target: Option<ObjectId>,
}

impl Construction {
    fn fresh<H>(self, heap: &Heap<H>, prototype: ObjectId) -> Result<Next, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let legacy = if let Some(id) = self.new_target {
            id == heap.intrinsic(Intrinsic::RegExp)?
        } else {
            true
        };
        Ok(Next::Initialize(Target::Fresh { prototype, legacy }))
    }

    fn pattern<H>(
        &mut self,
        heap: &Heap<H>,
        id: ObjectId,
        matched: bool,
    ) -> Result<Next, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match pattern(heap, id, matched)? {
            Pattern::Original(source, flags) => {
                self.source = Value::String(source);
                if matches!(self.flags, Value::Undefined) {
                    self.flags = Value::String(flags);
                }
            }
            Pattern::Public => return Ok(Next::Read(id, Member::Source)),
            Pattern::Ordinary => {}
        }
        Ok(Next::Prototype)
    }

    fn after<H>(
        &mut self,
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
                    return Ok(Next::Read(id, Member::Constructor));
                }
                self.pattern(heap, id, matched)
            }
            Member::Constructor => {
                let active = heap.intrinsic(Intrinsic::RegExp)?;
                if value.same_value(Value::Object(active)) {
                    return Ok(Next::Identity(id));
                }
                self.pattern(heap, id, true)
            }
            Member::Source => {
                self.source = value;
                if matches!(self.flags, Value::Undefined) {
                    return Ok(Next::Read(id, Member::Flags));
                }
                Ok(Next::Prototype)
            }
            Member::Flags => {
                self.flags = value;
                Ok(Next::Prototype)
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
        H: HeapHost + PatternAccess<PatternError = <H as Host>::Error>,
    {
        loop {
            budget.charge_fuel(host, 1).await?;
            match next {
                Next::Identity(id) => {
                    return Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(id))));
                }
                Next::Read(id, member) => {
                    let step = pin!(member.get(host, budget, heap, id)).await?;
                    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                        return Resume::suspend(heap, step, |()| After::Get(self, id, member));
                    };
                    next = self.after(heap, id, member, value)?;
                }
                Next::Prototype => {
                    let Some(id) = self.new_target else {
                        next = self.fresh(heap, heap.intrinsic(PROTOTYPE)?)?;
                        continue;
                    };
                    let step = pin!(jillclimb_constructor_prototype::begin(
                        host, budget, heap, id, PROTOTYPE
                    ))
                    .await?;
                    match step {
                        jillclimb_constructor_prototype::Step::Ready(proto) => {
                            next = self.fresh(heap, proto)?;
                        }
                        jillclimb_constructor_prototype::Step::Invoke(step) => {
                            return Resume::suspend(heap, step, |lookup| {
                                After::Prototype(self, lookup)
                            });
                        }
                    }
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
}

impl Member {
    async fn get<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        id: ObjectId,
    ) -> Result<CallStep<()>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let name: &[u16] = match self {
            Self::Match => {
                let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Match)?);
                return jillclimb_proxy_trap::read_key(
                    host,
                    budget,
                    heap,
                    id,
                    key,
                    Value::Object(id),
                );
            }
            Self::Constructor => &b"constructor".map(u16::from),
            Self::Source => &b"source".map(u16::from),
            Self::Flags => &b"flags".map(u16::from),
        };
        pin!(jillclimb_proxy_trap::read_named(
            host, budget, heap, id, name
        ))
        .await
    }
}

enum Next {
    Read(ObjectId, Member),
    Prototype,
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
        H: HeapHost + PatternAccess<PatternError = <H as Host>::Error>,
    {
        while let Some(field) = next {
            if let Some(value) = *self.at(field) {
                let step = pin!(jillclimb_regexp_steps::begin(
                    host,
                    budget,
                    heap,
                    Op::Text(value)
                ))
                .await?;
                let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                    return Resume::suspend(heap, step, |state| After::Text(self, field, state));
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

/// Direct native clones supply their own flags. Leave getters to the
/// resumable path before anything has been published.
pub struct IntrinsicClone {
    prototype: ObjectId,
    source: Value,
}

impl IntrinsicClone {
    pub fn read<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        receiver: ObjectId,
        target: ObjectId,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if target != heap.intrinsic(Intrinsic::RegExp)? {
            return Err(Fault::Unsupported);
        }
        let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Match)?);
        let Get::Value(matcher) = jillclimb_access::get(host, budget, heap, receiver, key)? else {
            return Err(Fault::Unsupported);
        };
        let matched = is_match(heap, receiver, matcher)?;
        let source = match pattern(heap, receiver, matched)? {
            Pattern::Original(source, _) => Value::String(source),
            Pattern::Public => read(host, budget, heap, receiver, &b"source".map(u16::from))?,
            Pattern::Ordinary => Value::Object(receiver),
        };
        let prototype = get_prototype_from_constructor(host, budget, heap, target, PROTOTYPE)?;
        Ok(Self { prototype, source })
    }

    /// Split can model the inaccessible sticky instance with a cursor.
    pub const fn parts(self) -> (ObjectId, Value) {
        (self.prototype, self.source)
    }

    /// Keep the validated matcher for a string iterator. Object conversion
    /// needs a guest frame and is deferred by the shared initializer.
    pub fn initialize<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        flags: StringId,
    ) -> impl Future<Output = Result<Result<ObjectId, Rejection>, Fault<H::Error>>>
    where
        H: HeapHost + PatternAccess<PatternError = <H as Host>::Error>,
    {
        let target = Target::Fresh {
            prototype: self.prototype,
            legacy: true,
        };
        target.stage(
            host,
            budget,
            heap,
            provided(self.source),
            Some(Value::String(flags)),
        )
    }
}

enum Pattern {
    Original(StringId, StringId),
    Public,
    Ordinary,
}

fn pattern<H>(heap: &Heap<H>, id: ObjectId, matched: bool) -> Result<Pattern, Fault<H::Error>>
where
    H: HeapHost,
{
    if let ObjectKind::RegExp { source, flags, .. } = heap.kind(id)? {
        return Ok(Pattern::Original(source, flags));
    }
    if matched {
        return Ok(Pattern::Public);
    }
    Ok(Pattern::Ordinary)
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
    H: HeapHost + PatternAccess<PatternError = <H as Host>::Error>,
{
    budget.charge_fuel(host, 1).await?;
    let mut state = Construction {
        source: call.arg(0),
        flags: call.arg(1),
        new_target: call.new_target,
    };
    let next = if method == RegExpMethod::Constructor {
        if let Value::Object(id) = state.source {
            Next::Read(id, Member::Match)
        } else {
            Next::Prototype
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
            && let ObjectKind::RegExp { source, flags, .. } = heap.kind(pattern)?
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
    H: HeapHost + PatternAccess<PatternError = <H as Host>::Error>,
{
    let (realm, after) = resume.0.enter(heap)?;
    if heap.realm() != realm {
        return Err(Fault::InvalidState);
    }
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(v) => v,
        Err(e) => return Ok(CallStep::Complete(BuiltinStep::Throw(e))),
    };
    heap.check_value(value)?;
    match after {
        After::Get(mut state, id, member) => {
            let next = state.after(heap, id, member, value)?;
            pin!(state.drive(host, budget, heap, next)).await
        }
        After::Prototype(state, lookup) => {
            let Some(proto) = lookup.finish(host, budget, heap, value)? else {
                return Ok(CallStep::Complete(TYPE_ERROR));
            };
            let next = state.fresh(heap, proto)?;
            pin!(state.drive(host, budget, heap, next)).await
        }
        After::Text(mut operands, field, state) => {
            let step = pin!(jillclimb_regexp_steps::resume(
                host,
                budget,
                heap,
                state,
                Ok(value)
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Resume::suspend(heap, step, |state| After::Text(operands, field, state));
            };
            *operands.at(field) = Some(value);
            pin!(operands.convert(host, budget, heap, field.next())).await
        }
    }
}

pub async fn compile<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + PatternAccess<PatternError = <H as Host>::Error>,
{
    immediate(pin!(begin(host, budget, heap, RegExpMethod::Compile, call)).await?)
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
    let step = pin!(jillclimb_regexp_steps::begin(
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
