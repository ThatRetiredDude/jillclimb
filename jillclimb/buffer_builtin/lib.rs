//! `ArrayBuffer` and single-agent `SharedArrayBuffer` built-ins.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt;

use binary::to_integer_saturating;
use buffers::{BufferHost, BufferId, Buffers};
use call::{BuiltinStep, Call, ErrorKind};
use coerce::to_number;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{
    ArrayBufferMethod, Builtin, Intrinsic, SharedArrayBufferMethod, TypedArrayMethod,
    WellKnownSymbol,
};
use length::Length;
use policy::{Budget, Fault, Resource};
use property::Kind;
use to_object::get_prototype_from_constructor;
use typed_array::{Buffer, Error, Transfer};
use value::{ObjectId, PropertyKey, Value};

/// Synchronous argument processing before requesting any storage. The VM
/// checks incoming handles and constructibility before dispatch.
pub struct Inputs<'a, H: HeapHost + BufferHost> {
    pub host: &'a H,
    pub budget: &'a mut Budget,
    pub heap: &'a Heap<H>,
    pub buffers: &'a Buffers<H>,
}

impl<H: HeapHost + BufferHost> Inputs<'_, H> {
    pub fn number(&mut self, value: Value) -> Result<f64, Failure<H::Error>> {
        to_number(self.host, self.budget, self.heap, value)?.ok_or(Failure::Guest(ErrorKind::Type))
    }

    pub fn integer(&mut self, value: Value) -> Result<i64, Failure<H::Error>> {
        Ok(to_integer_saturating(self.number(value)?))
    }

    pub fn index(&mut self, value: Value) -> Result<usize, Failure<H::Error>> {
        let n = self.number(value)?;
        Ok(Length::from_index(n)
            .ok_or(Failure::Guest(ErrorKind::Range))?
            .get())
    }

    pub fn optional_index(&mut self, value: Value) -> Result<Option<usize>, Failure<H::Error>> {
        if matches!(value, Value::Undefined) {
            return Ok(None);
        }
        Ok(Some(self.index(value)?))
    }

    pub fn property(&mut self, object: ObjectId, name: &[u16]) -> Result<Value, Fault<H::Error>> {
        let Some(key) = self.heap.find(self.host, self.budget, name)? else {
            return Ok(Value::Undefined);
        };
        let Some(desc) =
            self.heap
                .lookup(self.host, self.budget, object, PropertyKey::String(key))?
        else {
            return Ok(Value::Undefined);
        };
        match desc.kind {
            Kind::Data { value, .. } => Ok(value),
            Kind::Accessor { get: None, .. } => Ok(Value::Undefined),
            // TODO(anp) resume this operation after invoking the getter in the VM.
            Kind::Accessor { get: Some(_), .. } => Err(Fault::Unsupported),
        }
    }

    pub fn buffer(&self, value: Value) -> Result<Backing, Failure<H::Error>> {
        let Value::Object(object) = value else {
            return Err(Failure::Guest(ErrorKind::Type));
        };
        let ObjectKind::ArrayBuffer(id) = self.heap.kind(object)? else {
            return Err(Failure::Guest(ErrorKind::Type));
        };
        Ok(Backing {
            object,
            id,
            shape: self.buffers.get(id)?.0,
        })
    }

    /// Only default species construction can finish without another VM frame.
    pub fn default_species(
        &mut self,
        object: ObjectId,
        default: Intrinsic,
    ) -> Result<(), Failure<H::Error>> {
        let constructor = self.property(object, &b"constructor".map(u16::from))?;
        if matches!(constructor, Value::Undefined) {
            return Ok(());
        }
        let Value::Object(id) = constructor else {
            return Err(Failure::Guest(ErrorKind::Type));
        };
        let key = PropertyKey::Symbol(self.heap.well_known(WellKnownSymbol::Species)?);
        let Some(desc) = self.heap.lookup(self.host, self.budget, id, key)? else {
            return Ok(());
        };
        let species = match desc.kind {
            Kind::Data { value, .. } => value,
            Kind::Accessor { get: None, .. } => return Ok(()),
            Kind::Accessor { get: Some(get), .. } => {
                if !matches!(
                    self.heap.kind(get)?,
                    ObjectKind::Builtin(
                        Builtin::ArrayBuffer(ArrayBufferMethod::Species)
                            | Builtin::SharedArrayBuffer(SharedArrayBufferMethod::Species)
                            | Builtin::TypedArray(TypedArrayMethod::Species)
                    )
                ) {
                    return Err(Failure::Fault(Fault::Unsupported));
                }
                constructor
            }
        };
        if matches!(species, Value::Undefined | Value::Null) {
            return Ok(());
        }
        let Value::Object(target) = species else {
            return Err(Failure::Guest(ErrorKind::Type));
        };
        if target == self.heap.intrinsic(default)? {
            return Ok(());
        }
        let kind = self.heap.kind(target)?;
        if !kind.is_callable()
            || matches!(kind, ObjectKind::Builtin(builtin) if !builtin.is_constructor())
        {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        // TODO(anp) construct through the VM and revalidate after user code.
        Err(Failure::Fault(Fault::Unsupported))
    }

    fn plan(&mut self, method: Builtin, call: Call<'_>) -> Result<Action, Failure<H::Error>> {
        let (method, shared) = if let Builtin::ArrayBuffer(method) = method {
            (method, false)
        } else if let Builtin::SharedArrayBuffer(method) = method {
            (
                match method {
                    SharedArrayBufferMethod::Constructor => ArrayBufferMethod::Constructor,
                    SharedArrayBufferMethod::Species => ArrayBufferMethod::Species,
                    SharedArrayBufferMethod::ByteLength => ArrayBufferMethod::ByteLength,
                    SharedArrayBufferMethod::Grow => ArrayBufferMethod::Resize,
                    SharedArrayBufferMethod::Growable => ArrayBufferMethod::Resizable,
                    SharedArrayBufferMethod::MaxByteLength => ArrayBufferMethod::MaxByteLength,
                    SharedArrayBufferMethod::Slice => ArrayBufferMethod::Slice,
                },
                true,
            )
        } else {
            return Err(Failure::Fault(Fault::InvalidState));
        };
        let prototype = if shared {
            Intrinsic::SharedArrayBufferPrototype
        } else {
            Intrinsic::ArrayBufferPrototype
        };
        let first = call.arg(0);
        if method == ArrayBufferMethod::Constructor {
            let target = call.new_target.ok_or(Failure::Guest(ErrorKind::Type))?;
            let n = self.index(first)?;
            let maximum = if let Value::Object(options) = call.arg(1) {
                let value = self.property(options, &b"maxByteLength".map(u16::from))?;
                self.optional_index(value)?
            } else {
                None
            };
            let shape = if shared {
                Buffer::shared(n, maximum)?
            } else {
                Buffer::new(n, maximum)?
            };
            let prototype = get_prototype_from_constructor(
                self.host,
                self.budget,
                self.heap,
                target,
                prototype,
            )?;
            return Ok(Action::Create {
                shape,
                prototype,
                source: Source::Empty,
            });
        }
        if call.new_target.is_some() {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        if method == ArrayBufferMethod::Species {
            return Ok(Action::Return(call.receiver));
        }
        if method == ArrayBufferMethod::IsView {
            let is_view = if let Value::Object(id) = first {
                matches!(
                    self.heap.kind(id)?,
                    ObjectKind::DataView { .. } | ObjectKind::TypedArray { .. }
                )
            } else {
                false
            };
            return Ok(Action::Return(Value::Boolean(is_view)));
        }
        let Backing { object, id, shape } = self.buffer(call.receiver)?;
        if shape.is_shared() != shared {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        let length = Length::new(shape.byte_length()).ok_or(Fault::InvalidState)?;
        let value = match method {
            ArrayBufferMethod::ByteLength => Value::Number(length.number()),
            ArrayBufferMethod::Detached => Value::Boolean(shape.is_detached()),
            ArrayBufferMethod::MaxByteLength => {
                let max = Length::new(shape.max_byte_length()).ok_or(Fault::InvalidState)?;
                Value::Number(max.number())
            }
            ArrayBufferMethod::Resizable => Value::Boolean(!shape.is_fixed_length()),
            ArrayBufferMethod::Resize => {
                if shape.is_fixed_length() {
                    return Err(Failure::Guest(ErrorKind::Type));
                }
                let n = self.index(first)?;
                let next = if shared {
                    shape.grown(n)?
                } else {
                    shape.resized(n)?
                };
                return Ok(Action::Resize(id, next));
            }
            ArrayBufferMethod::Transfer | ArrayBufferMethod::TransferToFixedLength => {
                let n = self.optional_index(first)?;
                let mode = if method == ArrayBufferMethod::Transfer {
                    Transfer::Preserve
                } else {
                    Transfer::Fixed
                };
                return Ok(Action::Create {
                    shape: shape.transferred(n, mode)?,
                    prototype: self.heap.intrinsic(prototype)?,
                    source: Source::Transfer(id, mode),
                });
            }
            ArrayBufferMethod::Slice => {
                if shape.is_detached() {
                    return Err(Failure::Guest(ErrorKind::Type));
                }
                let start = length.clamped_index(self.integer(first)?);
                let end = if matches!(call.arg(1), Value::Undefined) {
                    length.get()
                } else {
                    length.clamped_index(self.integer(call.arg(1))?)
                };
                let size = end.saturating_sub(start);
                let default = if shared {
                    Intrinsic::SharedArrayBuffer
                } else {
                    Intrinsic::ArrayBuffer
                };
                self.default_species(object, default)?;
                let shape = if shared {
                    Buffer::shared(size, None)?
                } else {
                    Buffer::new(size, None)?
                };
                return Ok(Action::Create {
                    shape,
                    prototype: self.heap.intrinsic(prototype)?,
                    source: Source::Slice(id, start),
                });
            }
            ArrayBufferMethod::Constructor
            | ArrayBufferMethod::IsView
            | ArrayBufferMethod::Species => {
                return Err(Failure::Fault(Fault::InvalidState));
            }
        };
        Ok(Action::Return(value))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Backing {
    pub object: ObjectId,
    pub id: BufferId,
    pub shape: Buffer,
}

enum Action {
    Return(Value),
    Resize(BufferId, Buffer),
    Create {
        shape: Buffer,
        prototype: ObjectId,
        source: Source,
    },
}

#[derive(Clone, Copy)]
enum Source {
    Empty,
    Slice(BufferId, usize),
    Transfer(BufferId, Transfer),
}

/// Buffer argument errors throw in guest code. Resource and storage
/// failures always bypass guest handlers.
#[derive(Debug)]
pub enum Failure<E> {
    Guest(ErrorKind),
    Fault(Fault<E>),
}

impl<E> Failure<E> {
    pub fn completion(self) -> Result<BuiltinStep, Fault<E>> {
        match self {
            Self::Guest(kind) => Ok(BuiltinStep::Error(kind)),
            Self::Fault(fault) => Err(fault),
        }
    }
}

impl<E> From<Error> for Failure<E> {
    fn from(error: Error) -> Self {
        Self::Guest(match error {
            Error::Detached | Error::ViewOutOfBounds | Error::FixedLength | Error::WrongKind => {
                ErrorKind::Type
            }
            Error::InvalidLength
            | Error::InvalidOffset
            | Error::Misaligned
            | Error::InvalidIndex => ErrorKind::Range,
        })
    }
}

impl<E> From<Fault<E>> for Failure<E> {
    fn from(fault: Fault<E>) -> Self {
        Self::Fault(fault)
    }
}

impl<E: fmt::Display> fmt::Display for Failure<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Guest(kind) => kind.fmt(f),
            Self::Fault(fault) => fault.fmt(f),
        }
    }
}

impl<E: core::error::Error + 'static> core::error::Error for Failure<E> {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Guest(kind) => Some(kind),
            Self::Fault(fault) => Some(fault),
        }
    }
}

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    buffers: &mut Buffers<H>,
    method: Builtin,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + BufferHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let mut input = Inputs {
        host,
        budget,
        heap,
        buffers,
    };
    let action = match input.plan(method, call) {
        Ok(action) => action,
        Err(error) => return error.completion(),
    };
    let (shape, prototype, source) = match action {
        Action::Return(value) => return Ok(BuiltinStep::Return(value)),
        Action::Resize(id, shape) => {
            buffers.resize(host, budget, id, shape).await?;
            return Ok(BuiltinStep::Return(Value::Undefined));
        }
        Action::Create {
            shape,
            prototype,
            source,
        } => (shape, prototype, source),
    };
    let mut prepared = buffers.prepare(host, budget, shape).await?;
    if let Source::Slice(id, start) = source {
        prepared = prepared.initialize(|store, data, meter| {
            let src = store.get(id)?.1.get(start..).ok_or(Fault::InvalidState)?;
            if data.len() > src.len() {
                return Err(Fault::InvalidState);
            }
            for (dest, byte) in data.iter_mut().zip(src) {
                meter.charge(host, Resource::Fuel, 1)?;
                *dest = *byte;
            }
            Ok(())
        })?;
    }
    heap.reserve(host, prepared.budget(), 1, 0).await?;
    let mut batch = heap.batch();
    let kind = ObjectKind::ArrayBuffer(prepared.id());
    let object = batch.create_object(host, prepared.budget(), kind, Some(prototype))?;
    match source {
        Source::Transfer(id, mode) => prepared.commit_transfer(id, mode)?,
        Source::Empty | Source::Slice(..) => prepared.commit()?,
    };
    batch.commit();
    Ok(BuiltinStep::Return(Value::Object(object)))
}
