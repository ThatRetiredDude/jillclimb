//! Static and prototype codecs for the intrinsic `Uint8Array`.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use bigint_store::BigIntHost;
use binary::ElementType;
use buffer_builtin::Failure;
use buffers::BufferHost;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Intrinsic, TypedArrayMethod};
use length::Length;
use policy::{Budget, Fault, Resource};
use property::Descriptor;
use typed_create::{Creation, Source};
use uint8_codec::{Alphabet, Decode, Decoded, Encode, LastChunk};
use value::{ObjectId, PropertyKey, StringId, Value};
use view_access::Views;

pub struct Plan(Operation);

impl Plan {
    /// Single-step dispatch for callers without a guest callback stack.
    pub fn prepare<H>(
        state: &mut Views<'_, H>,
        method: TypedArrayMethod,
        call: Call<'_>,
    ) -> Result<Option<Self>, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        use TypedArrayMethod::{FromHex, SetFromHex, ToHex};
        if handles(method) {
            return match Action::prepare(state, method, call)? {
                Action::Run(plan) => Ok(Some(plan)),
                Action::Getter(..) => Err(Fault::Unsupported.into()),
            };
        }
        if !matches!(method, FromHex | SetFromHex | ToHex) {
            return Ok(None);
        }
        let operation = match Input::new(state.heap, method, call)? {
            Input::Decode(target, string) => Operation::Decode(target, string, Decode::Hex),
            Input::Encode(target) => Operation::Encode(target, Encode::Hex),
        };
        Ok(Some(Self(operation)))
    }

    pub async fn finish<H>(self, state: &mut Views<'_, H>) -> Result<Value, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let host = state.host;
        match self.0 {
            Operation::Decode(None, string, codec) => {
                let input = state.heap.string(string)?;
                let result = codec.measure(host, state.budget, input, input.len())?;
                if result.invalid() {
                    return Err(Failure::Guest(ErrorKind::Syntax));
                }
                let plan = Creation::Allocate {
                    prototype: state.heap.intrinsic(Intrinsic::Uint8ArrayPrototype)?,
                    element: ElementType::Uint8,
                    length: result.written(),
                    source: Source::Decoded(string, result),
                };
                Ok(Value::Object(pin!(plan.finish(state)).await?))
            }
            Operation::Decode(Some(target), string, codec) => {
                let view = state.indexed(target)?;
                let bounds = view.view.bounds(view.backing.shape)?;
                let input = state.heap.string(string)?;
                let result = codec.measure(host, state.budget, input, bounds.len())?;
                if !result.invalid() {
                    // One object, two names and two properties.
                    pin!(state.heap.reserve(host, state.budget, 5, 11)).await?;
                }
                let mut batch = state.heap.batch();
                let outcome = if result.invalid() {
                    Err(Failure::Guest(ErrorKind::Syntax))
                } else {
                    let object = summary(host, state.budget, &mut batch, result)?;
                    Ok(Value::Object(object))
                };
                // Publish the prefix even on a guest SyntaxError. A terminal
                // fault or dropped future rolls back both stores.
                if result.written() > 0 {
                    pin!(state.buffers.update(
                        host,
                        state.budget,
                        view.backing.id,
                        |_, bytes, budget| {
                            let target = bytes.get_mut(bounds).ok_or(Fault::Capacity)?;
                            let out = target.get_mut(..result.written()).ok_or(Fault::Capacity)?;
                            result.write(host, budget, batch.string(string)?, out)
                        }
                    ))
                    .await?;
                } else {
                    state.budget.check(host)?;
                }
                batch.commit();
                outcome
            }
            Operation::Encode(target, codec) => {
                let view = state.indexed(target)?;
                let bounds = view.view.bounds(view.backing.shape)?;
                let length = codec.size(bounds.len()).ok_or(Fault::Overflow)?;
                pin!(state.heap.reserve(host, state.budget, 1, length)).await?;
                let input = state
                    .buffers
                    .get(view.backing.id)?
                    .1
                    .get(bounds)
                    .ok_or(Fault::Capacity)?;
                let string =
                    state
                        .heap
                        .create_string(host, state.budget, length, |_, out, budget| {
                            codec.write(host, budget, input, out)?;
                            Ok(length)
                        })?;
                Ok(Value::String(string))
            }
        }
    }
}

enum Operation {
    Decode(Option<ObjectId>, StringId, Decode),
    Encode(ObjectId, Encode),
}

/// Continuations retain IDs, never borrowed options, input or buffer bounds.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    input: Input,
    options: ObjectId,
    alphabet: Option<Alphabet>,
}

impl Resume {
    fn advance<H>(
        mut self,
        state: &mut Views<'_, H>,
        mut supplied: Option<Value>,
    ) -> Result<Action, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        loop {
            let value = if let Some(value) = supplied.take() {
                value
            } else {
                let name: &[u16] = match (self.alphabet, self.input) {
                    (None, _) => &b"alphabet".map(u16::from),
                    (Some(_), Input::Decode(..)) => &b"lastChunkHandling".map(u16::from),
                    (Some(_), Input::Encode(_)) => &b"omitPadding".map(u16::from),
                };
                match access::named(state.host, state.budget, state.heap, self.options, name)? {
                    Get::Value(value) => value,
                    Get::Getter(callee) => return Ok(Action::Getter(callee, self)),
                }
            };
            if let Some(alphabet) = self.alphabet {
                return Ok(Action::Run(self.input.base64(state.heap, alphabet, value)?));
            }
            self.alphabet = Some(alphabet(state.heap, value)?);
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Input {
    Decode(Option<ObjectId>, StringId),
    Encode(ObjectId),
}

impl Input {
    fn new<H>(
        heap: &Heap<H>,
        method: TypedArrayMethod,
        call: Call<'_>,
    ) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost,
    {
        use TypedArrayMethod::{SetFromBase64, SetFromHex, ToBase64, ToHex};
        if call.new_target.is_some() {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        if matches!(method, ToBase64 | ToHex) {
            return Ok(Self::Encode(receiver(heap, call.receiver)?));
        }
        let target = if matches!(method, SetFromHex | SetFromBase64) {
            Some(receiver(heap, call.receiver)?)
        } else {
            None
        };
        let Value::String(input) = call.arg(0) else {
            return Err(Failure::Guest(ErrorKind::Type));
        };
        Ok(Self::Decode(target, input))
    }

    fn base64<H>(
        self,
        heap: &Heap<H>,
        alphabet: Alphabet,
        option: Value,
    ) -> Result<Plan, Failure<H::Error>>
    where
        H: HeapHost,
    {
        Ok(Plan(match self {
            Self::Decode(target, string) => {
                let codec = Decode::Base64(alphabet, last_chunk(heap, option)?);
                Operation::Decode(target, string, codec)
            }
            Self::Encode(target) => {
                let omit_padding = coerce::to_boolean(heap, option)?;
                Operation::Encode(
                    target,
                    Encode::Base64 {
                        alphabet,
                        omit_padding,
                    },
                )
            }
        }))
    }
}

enum Action {
    Run(Plan),
    Getter(ObjectId, Resume),
}

impl Action {
    fn prepare<H>(
        state: &mut Views<'_, H>,
        method: TypedArrayMethod,
        call: Call<'_>,
    ) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let input = Input::new(state.heap, method, call)?;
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
        Resume {
            input,
            options,
            alphabet: None,
        }
        .advance(state, None)
    }

    async fn step<H>(
        state: &mut Views<'_, H>,
        action: Result<Self, Failure<H::Error>>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let outcome = match action {
            Ok(Self::Getter(callee, resume)) => {
                return Ok(CallStep::Call {
                    callee,
                    receiver: Value::Object(resume.options),
                    args: Arguments::None,
                    resume,
                });
            }
            Ok(Self::Run(plan)) => pin!(plan.finish(state)).await,
            Err(error) => Err(error),
        };
        Ok(CallStep::Complete(match outcome {
            Ok(value) => BuiltinStep::Return(value),
            Err(error) => error.completion()?,
        }))
    }
}

/// Only Base64 methods can invoke option accessors.
pub const fn handles(method: TypedArrayMethod) -> bool {
    use TypedArrayMethod::{FromBase64, SetFromBase64, ToBase64};
    matches!(method, FromBase64 | SetFromBase64 | ToBase64)
}

/// Validate the brand and string before reading options. A getter can
/// change the second option or resize the buffer before bounds validation.
pub async fn begin<H>(
    state: &mut Views<'_, H>,
    method: TypedArrayMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    state.budget.charge(state.host, Resource::Fuel, 1)?;
    if !handles(method) {
        return Err(Fault::InvalidState);
    }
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
    state.budget.charge(state.host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => return Ok(CallStep::Complete(BuiltinStep::Throw(thrown))),
    };
    let action = resume.advance(state, Some(value));
    pin!(Action::step(state, action)).await
}

fn receiver<H>(heap: &Heap<H>, value: Value) -> Result<ObjectId, Failure<H::Error>>
where
    H: HeapHost,
{
    if let Value::Object(object) = value
        && let ObjectKind::TypedArray { view, .. } = heap.kind(object)?
        && view.element() == ElementType::Uint8
    {
        return Ok(object);
    }
    Err(Failure::Guest(ErrorKind::Type))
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
    result: Decoded,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = heap.intrinsic(Intrinsic::ObjectPrototype)?;
    let object = heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
    for (name, count) in [("read", result.read()), ("written", result.written())] {
        let key = PropertyKey::String(heap.intern_str(host, budget, name)?);
        let value = Value::Number(Length::new(count).ok_or(Fault::Overflow)?.number());
        if !heap.define(host, budget, object, key, Descriptor::data(value).into())? {
            return Err(Fault::InvalidState);
        }
    }
    Ok(object)
}
