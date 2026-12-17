//! Shared buffer witnesses, primitive conversions and staged backing storage.
#![no_std]

use core::fmt;
use core::pin::pin;

use jillclimb_binary::to_integer_saturating;
use jillclimb_buffer_span::{Overlap, Span};
use jillclimb_buffers::{BufferHost, BufferId, Buffers};
use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_coerce::to_number;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault};
use jillclimb_typed_array::{Buffer, Error, Transfer};
use jillclimb_value::{ObjectId, Value};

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
        match jillclimb_access::named(self.host, self.budget, self.heap, object, name)? {
            jillclimb_access::Get::Value(value) => Ok(value),
            // TODO(anp) resume this operation after invoking the getter in the VM.
            jillclimb_access::Get::Getter(_) => Err(Fault::Unsupported),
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
            shape: self.buffers.shape(self.host, id)?,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Backing {
    pub object: ObjectId,
    pub id: BufferId,
    pub shape: Buffer,
}

/// Writable backing storage and heap identities share one execution budget.
pub struct State<'a, H: HeapHost + BufferHost> {
    pub host: &'a H,
    pub budget: &'a mut Budget,
    pub heap: &'a mut Heap<H>,
    pub buffers: &'a mut Buffers<H>,
}

impl<H: HeapHost + BufferHost> State<'_, H> {
    pub const fn inputs(&mut self) -> Inputs<'_, H> {
        Inputs {
            host: self.host,
            budget: self.budget,
            heap: self.heap,
            buffers: self.buffers,
        }
    }

    /// Publish the object and its backing together. Transfer detaches
    /// the source only after all fallible storage requests have succeeded.
    pub async fn create(
        &mut self,
        shape: Buffer,
        prototype: ObjectId,
        source: Source,
    ) -> Result<ObjectId, Fault<H::Error>> {
        let host = self.host;
        let mut prepared = pin!(self.buffers.prepare(host, self.budget, shape)).await?;
        if let Source::Slice(id, start) = source {
            prepared = pin!(prepared.initialize_async(async |store, data, meter| {
                let end = store.shape(host, id)?.byte_length();
                for (index, byte) in (start..end).zip(data) {
                    meter.charge_fuel(host, 1).await?;
                    let next = index.checked_add(1).ok_or(Fault::Overflow)?;
                    store.read(host, id, index..next, core::slice::from_mut(byte))?;
                }
                Ok::<_, Fault<H::Error>>(())
            }))
            .await?;
        }
        pin!(self.heap.reserve(host, prepared.budget(), 1, 0)).await?;
        let mut batch = self.heap.batch();
        let kind = ObjectKind::ArrayBuffer(prepared.id());
        let object = batch.create_object(host, prepared.budget(), kind, Some(prototype))?;
        match source {
            Source::Transfer(id, mode) => prepared.commit_transfer(id, mode)?,
            Source::Empty | Source::Slice(..) => prepared.commit()?,
        };
        batch.commit();
        Ok(object)
    }

    /// Replace the requested prefix of an existing species result. Shrinkage
    /// can leave some or all of that prefix untouched.
    pub async fn copy(
        &mut self,
        source: BufferId,
        start: usize,
        target: BufferId,
        size: usize,
    ) -> Result<(), Fault<H::Error>> {
        let host = self.host;
        self.budget.check(host)?;
        if size == 0 {
            return Ok(());
        }
        let length = self.buffers.shape(host, source)?.byte_length();
        let size = size.min(length.saturating_sub(start));
        if size == 0 {
            return Ok(());
        }
        let source = Span::bytes(source, start, size)?;
        let target = Span::bytes(target, 0, size)?;
        pin!(target.copy_from(host, self.budget, self.buffers, source, Overlap::Forward)).await
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Source {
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
