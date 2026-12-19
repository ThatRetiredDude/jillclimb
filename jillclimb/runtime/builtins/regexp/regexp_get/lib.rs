//! ECMAScript regular expression accessors and string output.
#![no_std]

use core::pin::pin;

use jillclimb_access::{Get, Selection, named as lookup};
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Batch, Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::{Builtin, Intrinsic, Key, RegExpMethod};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_regexp_display::Part;
use jillclimb_value::{ObjectId, StringId, Value};

pub use jillclimb_regexp_display::{escape, source};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

// ECMA-262 Get order is observable, including on generic objects.
const FLAGS: [(RegExpMethod, u8); 8] = [
    (RegExpMethod::HasIndices, b'd'),
    (RegExpMethod::Global, b'g'),
    (RegExpMethod::IgnoreCase, b'i'),
    (RegExpMethod::Multiline, b'm'),
    (RegExpMethod::DotAll, b's'),
    (RegExpMethod::Unicode, b'u'),
    (RegExpMethod::UnicodeSets, b'v'),
    (RegExpMethod::Sticky, b'y'),
];

/// An inert flags spelling. Intrinsic flags stay in eight inline units;
/// an overridden string refers to the original, immutable guest value.
pub struct FlagText<'h, H: HeapHost> {
    heap: &'h mut Heap<H>,
    spelling: Spelling,
}

impl<'h, H: HeapHost> FlagText<'h, H> {
    pub const fn heap(&self) -> &Heap<H> {
        self.heap
    }

    pub fn units(&self) -> Result<&[u16], Fault<H::Error>> {
        match &self.spelling {
            Spelling::Intrinsic { units, len } => {
                units.get(..usize::from(*len)).ok_or(Fault::InvalidState)
            }
            Spelling::Primitive(value) => value.units(self.heap.strings()?),
        }
    }

    /// Start the matcher's batch on the issuing heap. The captured string
    /// index cannot move or be resolved on a peer before the batch opens.
    pub async fn intern(
        self,
        host: &H,
        budget: &mut Budget,
    ) -> Result<(Batch<'h, H>, StringId), Fault<H::Error>> {
        self.heap.check_payer(budget)?;
        let mut batch = self.heap.batch();
        let text = match &self.spelling {
            Spelling::Intrinsic { units, len } => {
                units.get(..usize::from(*len)).ok_or(Fault::InvalidState)?
            }
            Spelling::Primitive(text) => {
                let Some(inline) = text.inline() else {
                    let id = text.intern(host, budget, &mut batch)?;
                    return Ok((batch, id));
                };
                inline
            }
        };
        pin!(batch.reserve(host, budget, 1, text.len())).await?;
        let id = batch.intern(host, budget, text)?;
        Ok((batch, id))
    }
}

enum Spelling {
    Intrinsic { units: [u16; FLAGS.len()], len: u8 },
    Primitive(jillclimb_coerce::Text),
}

/// One suspended getter or conversion. The caller saves it on the metered
/// guest frame stack. No descriptor or heap borrow survives a guest call.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    next: Next,
    after: After,
}

impl Resume {
    pub fn check_heap<H>(self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self.after {
            After::Get(get) => get.enter(heap),
            After::Flag(flags) => flags.enter(heap).map(|_| ()),
            After::Primitive(state) => state.check_heap(heap),
        }
    }
}

/// A raw flags read returns the property itself. It never parks a source
/// spelling from RegExp.prototype.toString in an enclosing protocol.
#[derive(Clone, Copy, Debug)]
pub struct FlagsResume(After);

impl From<FlagsResume> for Resume {
    fn from(state: FlagsResume) -> Self {
        Self {
            next: Next::Return,
            after: state.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Return,
    Source(ObjectId),
    Suffix(Part),
}

#[derive(Clone, Copy, Debug)]
enum After {
    Get(PendingGetter<()>),
    Flag(PendingGetter<Flags>),
    Primitive(jillclimb_text_primitive::Resume),
}

enum Input {
    Read(ObjectId, RegExpMethod),
    Flags(Flags),
    Value(Value),
}

/// Get each boolean property exactly once, in order. Its getter can change
/// the descriptor or value of any later property.
#[derive(Clone, Copy, Debug)]
struct Flags {
    id: ObjectId,
    property: u8,
    letters: [u8; FLAGS.len()],
    count: u8,
}

impl Flags {
    const fn new(id: ObjectId) -> Self {
        Self {
            id,
            property: 0,
            letters: [0; FLAGS.len()],
            count: 0,
        }
    }

    fn push<H>(&mut self, heap: &Heap<H>, value: Value) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (_, letter) = FLAGS
            .get(usize::from(self.property))
            .ok_or(Fault::InvalidState)?;
        if jillclimb_coerce::to_boolean(heap, value)? {
            *self
                .letters
                .get_mut(usize::from(self.count))
                .ok_or(Fault::InvalidState)? = *letter;
            self.count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
        }
        self.property = self.property.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    }

    fn collect<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Collected, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let receiver = Value::Object(self.id);
        while let Some(&(method, _)) = FLAGS.get(usize::from(self.property)) {
            let mut storage = [0; "unicodeSets".len()];
            let key = name(method, &mut storage)?;
            let get = match jillclimb_access::select_named(host, budget, heap, self.id, key)? {
                Selection::Absent => Get::Value(Value::Undefined),
                Selection::Own(property) => Get::from_descriptor(property),
                Selection::Namespace(_) | Selection::Proxy(_) | Selection::Indexed(..) => {
                    return Ok(Collected::Intercepted(method, self));
                }
            };
            let value = match get {
                Get::Value(value) => value,
                Get::Getter(callee) => {
                    if let Some(getter) = local_getter(heap, callee)?
                        && flag(getter).is_some()
                    {
                        let result = has_flag(heap, receiver, getter)?;
                        let BuiltinStep::Return(value) = result else {
                            return Ok(Collected::Incompatible);
                        };
                        value
                    } else {
                        // A getter may even be the flags getter itself. Only
                        // the guest frame stack can invoke it recursively.
                        return Ok(Collected::Getter(callee, self));
                    }
                }
            };
            self.push(heap, value)?;
        }
        Ok(Collected::Ready(self))
    }
}

enum Collected {
    Ready(Flags),
    Getter(ObjectId, Flags),
    Intercepted(RegExpMethod, Flags),
    Incompatible,
}

fn name<E>(method: RegExpMethod, storage: &mut [u16]) -> Result<&[u16], Fault<E>> {
    let Key::String(name) = Builtin::RegExp(method).definition().key else {
        return Err(Fault::InvalidState);
    };
    let key = storage.get_mut(..name.len()).ok_or(Fault::InvalidState)?;
    for (unit, byte) in key.iter_mut().zip(name.bytes()) {
        *unit = u16::from(byte);
    }
    Ok(key)
}

fn flag(method: RegExpMethod) -> Option<u8> {
    let (_, flag) = FLAGS.into_iter().find(|(getter, _)| *getter == method)?;
    Some(flag)
}

pub fn has_flag<H>(
    heap: &Heap<H>,
    receiver: Value,
    method: RegExpMethod,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let flag = flag(method).ok_or(Fault::InvalidState)?;
    let Value::Object(object) = receiver else {
        return Ok(TYPE_ERROR);
    };
    if let ObjectKind::RegExp { flags, .. } = heap.kind(object)? {
        let units = heap.string(flags)?;
        if units.len() > 8 {
            return Err(Fault::InvalidState);
        }
        return Ok(BuiltinStep::Return(Value::Boolean(
            units.contains(&u16::from(flag)),
        )));
    }
    if object == heap.intrinsic(Intrinsic::RegExpPrototype)? {
        return Ok(BuiltinStep::Return(Value::Undefined));
    }
    Ok(TYPE_ERROR)
}

/// A borrowed getter recognizes its own realm's prototype and throws
/// errors from that realm. Let the VM switch realms before calling it.
fn local_getter<H>(
    heap: &Heap<H>,
    callee: ObjectId,
) -> Result<Option<RegExpMethod>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let ObjectKind::Builtin(Builtin::RegExp(method)) = heap.kind(callee)?
        && heap.realm_of(callee)? == heap.realm()
    {
        return Ok(Some(method));
    }
    Ok(None)
}

pub fn read<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    id: ObjectId,
    key: &[u16],
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    match lookup(host, budget, heap, id, key)? {
        Get::Value(value) => Ok(value),
        Get::Getter(_) => Err(Fault::Unsupported),
    }
}

/// Read and convert observable flags for a native symbol method. A caller
/// that needs a JS-visible value or a guest getter uses `begin_flags`.
/// `None` requests a guest `TypeError`.
pub fn native_flags<'h, H>(
    host: &H,
    budget: &mut Budget,
    heap: &'h mut Heap<H>,
    id: ObjectId,
) -> Result<Option<FlagText<'h, H>>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.charge(host, Resource::Fuel, 1)?;
    let raw = match lookup(host, budget, heap, id, &b"flags".map(u16::from))? {
        Get::Value(value) => value,
        Get::Getter(callee) => {
            let Some(method) = local_getter(heap, callee)? else {
                return Err(Fault::Unsupported);
            };
            if method == RegExpMethod::Flags {
                let read = Flags::new(id).collect(host, budget, heap)?;
                budget.check(host)?;
                return match read {
                    Collected::Ready(flags) => Ok(Some(FlagText {
                        heap,
                        spelling: Spelling::Intrinsic {
                            units: flags.letters.map(u16::from),
                            len: flags.count,
                        },
                    })),
                    Collected::Getter(..) | Collected::Intercepted(..) => Err(Fault::Unsupported),
                    Collected::Incompatible => Ok(None),
                };
            }
            if flag(method).is_none() {
                return Err(Fault::Unsupported);
            }
            let step = has_flag(heap, Value::Object(id), method)?;
            budget.check(host)?;
            let BuiltinStep::Return(value) = step else {
                return Ok(None);
            };
            value
        }
    };
    budget.check(host)?;
    Ok(jillclimb_coerce::Text::new(raw)?.map(|text| FlagText {
        heap,
        spelling: Spelling::Primitive(text),
    }))
}

/// Get the possibly overridden flags value without applying `ToString`.
pub async fn begin_flags<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
) -> Result<CallStep<FlagsResume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    let step = pin!(drive(
        host,
        budget,
        heap,
        Next::Return,
        Input::Read(id, RegExpMethod::Flags)
    ))
    .await?;
    Ok(step.map_resume(|state| FlagsResume(state.after)))
}

pub async fn resume_flags<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    state: FlagsResume,
    result: Result<Value, Value>,
) -> Result<CallStep<FlagsResume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = pin!(resume(host, budget, heap, state.into(), result)).await?;
    Ok(step.map_resume(|state| FlagsResume(state.after)))
}

/// Start the flags getter or `RegExp.prototype.toString`.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: RegExpMethod,
    receiver: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let Value::Object(id) = receiver else {
        return Ok(CallStep::Complete(TYPE_ERROR));
    };
    let (next, input) = if method == RegExpMethod::Flags {
        (Next::Return, Input::Flags(Flags::new(id)))
    } else if method == RegExpMethod::ToString {
        (Next::Source(id), Input::Read(id, RegExpMethod::Source))
    } else {
        return Err(Fault::InvalidState);
    };
    pin!(drive(host, budget, heap, next, input)).await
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
    resume.check_heap(heap)?;
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(error) => return Ok(CallStep::Complete(BuiltinStep::Throw(error))),
    };
    heap.check_value(value)?;
    let next = resume.next;
    let input = match resume.after {
        After::Get(_) => Input::Value(value),
        After::Flag(flags) => {
            let mut flags = flags.enter(heap)?;
            flags.push(heap, value)?;
            Input::Flags(flags)
        }
        After::Primitive(state) => {
            let step = pin!(jillclimb_text_primitive::resume(
                host,
                budget,
                heap,
                state,
                Ok(value)
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|state| Resume {
                    next,
                    after: After::Primitive(state),
                }));
            };
            Input::Value(value)
        }
    };
    pin!(drive(host, budget, heap, next, input)).await
}

async fn drive<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    mut next: Next,
    mut input: Input,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    loop {
        budget.charge_fuel(host, 1).await?;
        let mut part = match input {
            Input::Value(value) => Part::Primitive(value),
            Input::Read(id, method) => {
                let mut storage = [0; "unicodeSets".len()];
                let key = name(method, &mut storage)?;
                let step = pin!(jillclimb_proxy_trap::read_named(
                    host, budget, heap, id, key
                ))
                .await?;
                if let CallStep::Complete(BuiltinStep::Return(value)) = step {
                    input = Input::Value(value);
                    continue;
                }
                // Only intrinsic accessors can provide an inline spelling.
                // Intercepted reads keep their protected Reflect arguments.
                let getter = if let CallStep::Call {
                    callee,
                    args: Arguments::None,
                    ..
                } = step
                {
                    local_getter(heap, callee)?
                } else {
                    None
                };
                match getter {
                    Some(RegExpMethod::Flags) => {
                        input = Input::Flags(Flags::new(id));
                        continue;
                    }
                    Some(RegExpMethod::Source) if !matches!(next, Next::Return) => {
                        // Preserve the current source across later guest calls.
                        let Some(source) = jillclimb_regexp_display::original(heap, id)? else {
                            return Ok(CallStep::Complete(TYPE_ERROR));
                        };
                        source
                    }
                    Some(method) if flag(method).is_some() => {
                        let result = has_flag(heap, Value::Object(id), method)?;
                        let BuiltinStep::Return(value) = result else {
                            return Ok(CallStep::Complete(result));
                        };
                        Part::Primitive(value)
                    }
                    _ => {
                        return step.try_map_resume(|()| {
                            Ok(Resume {
                                next,
                                after: After::Get(heap.suspend_getter(())?),
                            })
                        });
                    }
                }
            }
            Input::Flags(flags) => match flags.collect(host, budget, heap)? {
                Collected::Ready(flags) => Part::Letters(flags.letters, flags.count),
                Collected::Getter(callee, flags) => {
                    return Ok(CallStep::Call {
                        callee,
                        receiver: Value::Object(flags.id),
                        args: Arguments::None,
                        resume: Resume {
                            next,
                            after: After::Flag(heap.suspend_getter(flags)?),
                        },
                    });
                }
                Collected::Intercepted(method, mut flags) => {
                    let mut storage = [0; "unicodeSets".len()];
                    let key = name(method, &mut storage)?;
                    let step = pin!(jillclimb_proxy_trap::read_named(
                        host, budget, heap, flags.id, key
                    ))
                    .await?;
                    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                        return step.try_map_resume(|()| {
                            Ok(Resume {
                                next,
                                after: After::Flag(heap.suspend_getter(flags)?),
                            })
                        });
                    };
                    flags.push(heap, value)?;
                    input = Input::Flags(flags);
                    continue;
                }
                Collected::Incompatible => return Ok(CallStep::Complete(TYPE_ERROR)),
            },
        };
        if matches!(next, Next::Return) {
            let step = if let Part::Primitive(value) = part {
                BuiltinStep::Return(value)
            } else {
                pin!(jillclimb_regexp_display::create(
                    host,
                    budget,
                    heap,
                    &[part]
                ))
                .await?
            };
            return Ok(CallStep::Complete(step));
        }
        if let Part::Primitive(raw @ (Value::Object(_) | Value::BigInt(_))) = part {
            let step = pin!(jillclimb_text_primitive::begin(host, budget, heap, raw)).await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|state| Resume {
                    next,
                    after: After::Primitive(state),
                }));
            };
            part = Part::Primitive(value);
        }
        // A symbol source throws before even looking up flags.
        if matches!(part, Part::Primitive(Value::Symbol(_))) {
            return Ok(CallStep::Complete(TYPE_ERROR));
        }
        match next {
            Next::Source(id) => {
                next = Next::Suffix(part);
                input = Input::Read(id, RegExpMethod::Flags);
            }
            Next::Suffix(pattern) => {
                let parts = [Part::Slash, pattern, Part::Slash, part];
                let result =
                    pin!(jillclimb_regexp_display::create(host, budget, heap, &parts)).await?;
                return Ok(CallStep::Complete(result));
            }
            Next::Return => return Err(Fault::InvalidState),
        }
    }
}

/// Direct callers cannot invoke guest callbacks.
pub const fn immediate<R, E>(step: CallStep<R>) -> Result<BuiltinStep, Fault<E>>
where
    R: Copy,
{
    match step {
        CallStep::Complete(outcome) => Ok(outcome),
        CallStep::Call { .. } | CallStep::Forward { .. } => Err(Fault::Unsupported),
    }
}
