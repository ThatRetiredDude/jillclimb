//! Static and prototype codecs for the intrinsic `Uint8Array`.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bigint_store::BigIntHost;
use binary::ElementType;
use buffer_builtin::Failure;
use buffers::BufferHost;
use call::{Call, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Intrinsic, TypedArrayMethod};
use length::Length;
use policy::{Budget, Fault};
use property::Descriptor;
use typed_create::{Creation, Source};
use uint8_codec::{Alphabet, Decode, Decoded, Encode, LastChunk};
use value::{ObjectId, PropertyKey, StringId, Value};
use view_access::Views;

pub struct Plan(Operation);

impl Plan {
    /// Validate the brand and string before reading options, but obtain
    /// the buffer bounds only after those property reads.
    pub fn prepare<H>(
        state: &mut Views<'_, H>,
        method: TypedArrayMethod,
        call: Call<'_>,
    ) -> Result<Option<Self>, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        use TypedArrayMethod::{FromBase64, FromHex, SetFromBase64, SetFromHex, ToBase64, ToHex};
        let (operation, options) =
            if matches!(method, FromHex | FromBase64 | SetFromHex | SetFromBase64) {
                let target = if matches!(method, SetFromHex | SetFromBase64) {
                    Some(receiver(state.heap, call.receiver)?)
                } else {
                    None
                };
                let Value::String(string) = call.arg(0) else {
                    return Err(Failure::Guest(ErrorKind::Type));
                };
                if matches!(method, FromHex | SetFromHex) {
                    return Ok(Some(Self(Operation::Decode(target, string, Decode::Hex))));
                }
                (
                    Operation::Decode(
                        target,
                        string,
                        Decode::Base64(Alphabet::Standard, LastChunk::Loose),
                    ),
                    call.arg(1),
                )
            } else if matches!(method, ToHex | ToBase64) {
                let target = receiver(state.heap, call.receiver)?;
                if method == ToHex {
                    return Ok(Some(Self(Operation::Encode(target, Encode::Hex))));
                }
                (
                    Operation::Encode(
                        target,
                        Encode::Base64 {
                            alphabet: Alphabet::Standard,
                            omit_padding: false,
                        },
                    ),
                    call.arg(0),
                )
            } else {
                return Ok(None);
            };
        if matches!(options, Value::Undefined) {
            return Ok(Some(Self(operation)));
        }
        let Value::Object(options) = options else {
            return Err(Failure::Guest(ErrorKind::Type));
        };
        // TODO(anp) resume option accessors through the guest frame stack.
        let mut input = state.inputs();
        let value = input.property(options, &b"alphabet".map(u16::from))?;
        let alphabet = alphabet(input.heap, value)?;
        let operation = match operation {
            Operation::Decode(target, string, _) => {
                let value = input.property(options, &b"lastChunkHandling".map(u16::from))?;
                let codec = Decode::Base64(alphabet, last_chunk(input.heap, value)?);
                Operation::Decode(target, string, codec)
            }
            Operation::Encode(target, _) => {
                let value = input.property(options, &b"omitPadding".map(u16::from))?;
                let omit_padding = coerce::to_boolean(input.heap, value)?;
                Operation::Encode(
                    target,
                    Encode::Base64 {
                        alphabet,
                        omit_padding,
                    },
                )
            }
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
