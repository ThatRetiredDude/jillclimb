//! Static and prototype codecs for the intrinsic `Uint8Array`.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffer_span::Span;
use jillclimb_buffers::BufferHost;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::{Intrinsic, TypedArrayMethod};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault};
use jillclimb_property::Descriptor;
use jillclimb_typed_create::Creation;
use jillclimb_uint8_codec::{Alphabet, Decode, Encode, LastChunk};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};
use jillclimb_view_access::{Uint8Receiver, Views, WritableUint8};

/// Codec direction determines the required receiver capability.
#[derive(Clone, Copy)]
pub enum Method {
    From(Format),
    SetFrom(Format),
    To(Format),
}

impl Method {
    pub const fn parse(method: TypedArrayMethod) -> Option<Self> {
        use TypedArrayMethod::{FromBase64, FromHex, SetFromBase64, SetFromHex, ToBase64, ToHex};
        let format = if matches!(method, FromHex | SetFromHex | ToHex) {
            Format::Hex
        } else {
            Format::Base64
        };
        if matches!(method, FromHex | FromBase64) {
            Some(Self::From(format))
        } else if matches!(method, SetFromHex | SetFromBase64) {
            Some(Self::SetFrom(format))
        } else if matches!(method, ToHex | ToBase64) {
            Some(Self::To(format))
        } else {
            None
        }
    }
}

#[derive(Clone, Copy)]
pub enum Format {
    Base64,
    Hex,
}

enum Operation {
    Decode(Option<WritableUint8>, StringId, Decode),
    Encode(Uint8Receiver, Encode),
}

impl Operation {
    async fn finish<H>(self, state: &mut Views<'_, H>) -> Result<Value, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let host = state.host;
        match self {
            Self::Decode(None, string, codec) => {
                let plan = Creation::decode(state, string, codec)?;
                Ok(Value::Object(pin!(plan.finish(state)).await?))
            }
            Self::Decode(Some(target), string, codec) => {
                let view = state.indexed(target.id())?;
                let bounds = view.view.bounds(view.backing.shape)?;
                // Reservation may relocate the heap. Keep both passes and
                // publication inside this exclusive borrow of the issuing
                // state, using one immutable string ID throughout.
                let plan =
                    codec.measure(host, state.budget, state.heap.string(string)?, bounds.len())?;
                let (read, written, invalid) = (plan.read(), plan.written(), plan.invalid());
                if !invalid {
                    // One object, two names and two properties.
                    pin!(state.heap.reserve(host, state.budget, 5, 11)).await?;
                }
                let mut batch = state.heap.batch();
                let summary = if invalid {
                    None
                } else {
                    Some(summary(host, state.budget, &mut batch, read, written)?)
                };
                // A guest SyntaxError still publishes the decoded prefix.
                let source = batch
                    .string(string)?
                    .get(..read)
                    .ok_or(Fault::InvalidState)?;
                if written > 0 {
                    let target = Span::bytes(view.backing.id, bounds.start, written)?;
                    pin!(
                        target.replace(host, state.budget, state.buffers, |out, budget| {
                            if out.len() != written {
                                return Err(Fault::Capacity);
                            }
                            codec.decode_exact(host, budget, source, out)
                        })
                    )
                    .await?;
                } else {
                    state.budget.check(host)?;
                }
                batch.commit();
                match summary {
                    Some(object) => Ok(Value::Object(object)),
                    None => Err(Failure::Guest(ErrorKind::Syntax)),
                }
            }
            Self::Encode(target, codec) => {
                let view = state.indexed(target.id())?;
                let bounds = view.view.bounds(view.backing.shape)?;
                let length = codec.size(bounds.len()).ok_or(Fault::Overflow)?;
                pin!(state.heap.reserve(host, state.budget, 1, length)).await?;
                let string =
                    state
                        .heap
                        .create_string(host, state.budget, length, |_, out, budget| {
                            codec.write_range(host, budget, bounds, out, |index| {
                                let end = index.checked_add(1).ok_or(Fault::Overflow)?;
                                let mut byte = 0;
                                state.buffers.read(
                                    host,
                                    view.backing.id,
                                    index..end,
                                    core::slice::from_mut(&mut byte),
                                )?;
                                Ok(byte)
                            })?;
                            Ok(length)
                        })?;
                Ok(Value::String(string))
            }
        }
    }
}

/// Continuations retain IDs, never borrowed options, input or buffer bounds.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Lookup>);

#[derive(Clone, Copy, Debug)]
struct Lookup {
    input: Input,
    options: ObjectId,
    alphabet: Option<Alphabet>,
}

impl Lookup {
    fn received<H>(mut self, heap: &Heap<H>, value: Value) -> Result<Action, Failure<H::Error>>
    where
        H: HeapHost,
    {
        if let Some(alphabet) = self.alphabet {
            return Ok(Action::Run(self.input.base64(heap, alphabet, value)?));
        }
        self.alphabet = Some(alphabet(heap, value)?);
        Ok(Action::Read(self))
    }
}

#[derive(Clone, Copy, Debug)]
enum Input {
    Decode(Option<WritableUint8>, StringId),
    Encode(Uint8Receiver),
}

impl Input {
    fn new<H>(
        state: &Views<'_, H>,
        method: Method,
        call: Call<'_>,
    ) -> Result<(Self, Format), Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        if call.new_target.is_some() {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        let (target, format) = match method {
            Method::To(format) => {
                let source = Uint8Receiver::new(state.heap, call.receiver)?;
                return Ok((Self::Encode(source), format));
            }
            Method::SetFrom(format) => (Some(WritableUint8::new(state, call.receiver)?), format),
            Method::From(format) => (None, format),
        };
        let Value::String(input) = call.arg(0) else {
            return Err(Failure::Guest(ErrorKind::Type));
        };
        Ok((Self::Decode(target, input), format))
    }

    fn base64<H>(
        self,
        heap: &Heap<H>,
        alphabet: Alphabet,
        option: Value,
    ) -> Result<Operation, Failure<H::Error>>
    where
        H: HeapHost,
    {
        Ok(match self {
            Self::Decode(target, string) => {
                let codec = Decode::Base64(alphabet, last_chunk(heap, option)?);
                Operation::Decode(target, string, codec)
            }
            Self::Encode(target) => {
                let omit_padding = jillclimb_coerce::to_boolean(heap, option)?;
                Operation::Encode(
                    target,
                    Encode::Base64 {
                        alphabet,
                        omit_padding,
                    },
                )
            }
        })
    }
}

enum Action {
    Read(Lookup),
    Run(Operation),
}

impl Action {
    fn prepare<H>(
        state: &Views<'_, H>,
        method: Method,
        call: Call<'_>,
    ) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let (input, format) = Input::new(state, method, call)?;
        if matches!(format, Format::Hex) {
            let operation = match input {
                Input::Decode(target, string) => Operation::Decode(target, string, Decode::Hex),
                Input::Encode(target) => Operation::Encode(target, Encode::Hex),
            };
            return Ok(Self::Run(operation));
        }
        let options = match input {
            Input::Decode(..) => call.arg(1),
            Input::Encode(_) => call.arg(0),
        };
        if matches!(options, Value::Undefined) {
            return Ok(Self::Run(input.base64(
                state.heap,
                Alphabet::Standard,
                Value::Undefined,
            )?));
        }
        let Value::Object(options) = options else {
            return Err(Failure::Guest(ErrorKind::Type));
        };
        Ok(Self::Read(Lookup {
            input,
            options,
            alphabet: None,
        }))
    }

    async fn step<H>(
        state: &mut Views<'_, H>,
        mut action: Result<Self, Failure<H::Error>>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let outcome = loop {
            let next = match action {
                Err(error) => break Err(error),
                Ok(Self::Run(operation)) => break pin!(operation.finish(state)).await,
                Ok(Self::Read(next)) => next,
            };
            let name: &[u16] = match (next.alphabet, next.input) {
                (None, _) => &b"alphabet".map(u16::from),
                (Some(_), Input::Decode(..)) => &b"lastChunkHandling".map(u16::from),
                (Some(_), Input::Encode(_)) => &b"omitPadding".map(u16::from),
            };
            let step = pin!(jillclimb_proxy_trap::read_named(
                state.host,
                state.budget,
                state.heap,
                next.options,
                name
            ))
            .await?;
            match step {
                CallStep::Complete(BuiltinStep::Return(value)) => {
                    action = next.received(state.heap, value);
                }
                CallStep::Complete(done) => return Ok(CallStep::Complete(done)),
                CallStep::Call { .. } | CallStep::Forward { .. } => {
                    let pending = state.heap.suspend_getter(next)?;
                    return Ok(step.map_resume(|()| Resume(pending)));
                }
            }
        };
        Ok(CallStep::Complete(match outcome {
            Ok(value) => BuiltinStep::Return(value),
            Err(error) => error.completion()?,
        }))
    }
}

/// Validate the brand and string before reading options. A getter can
/// change the second option or resize the buffer before bounds validation.
pub async fn begin<H>(
    state: &mut Views<'_, H>,
    method: Method,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    state.budget.charge_fuel(state.host, 1).await?;
    let action = Action::prepare(state, method, call);
    pin!(Action::step(state, action)).await
}

/// Continue after exactly one guest getter return or throw.
pub async fn resume<H>(
    state: &mut Views<'_, H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let next = resume.0.enter(state.heap)?;
    state.budget.charge_fuel(state.host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => {
            state.heap.check_value(thrown)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(thrown)));
        }
    };
    state.heap.check_value(value)?;
    let action = next.received(state.heap, value);
    pin!(Action::step(state, action)).await
}

fn alphabet<H>(heap: &Heap<H>, value: Value) -> Result<Alphabet, Failure<H::Error>>
where
    H: HeapHost,
{
    if matches!(value, Value::Undefined) {
        return Ok(Alphabet::Standard);
    }
    if let Value::String(id) = value {
        let units = heap.string(id)?;
        if units == b"base64".map(u16::from) {
            return Ok(Alphabet::Standard);
        }
        if units == b"base64url".map(u16::from) {
            return Ok(Alphabet::Url);
        }
    }
    Err(Failure::Guest(ErrorKind::Type))
}

fn last_chunk<H>(heap: &Heap<H>, value: Value) -> Result<LastChunk, Failure<H::Error>>
where
    H: HeapHost,
{
    if matches!(value, Value::Undefined) {
        return Ok(LastChunk::Loose);
    }
    if let Value::String(id) = value {
        let units = heap.string(id)?;
        if units == b"loose".map(u16::from) {
            return Ok(LastChunk::Loose);
        }
        if units == b"strict".map(u16::from) {
            return Ok(LastChunk::Strict);
        }
        if units == b"stop-before-partial".map(u16::from) {
            return Ok(LastChunk::StopBeforePartial);
        }
    }
    Err(Failure::Guest(ErrorKind::Type))
}

fn summary<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    read: usize,
    written: usize,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = heap.intrinsic(Intrinsic::ObjectPrototype)?;
    let object = heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
    for (name, count) in [("read", read), ("written", written)] {
        let key = PropertyKey::String(heap.intern_str(host, budget, name)?);
        let value = Value::Number(Length::new(count).ok_or(Fault::Overflow)?.number());
        if !heap.define(host, budget, object, key, Descriptor::data(value).into())? {
            return Err(Fault::InvalidState);
        }
    }
    Ok(object)
}
