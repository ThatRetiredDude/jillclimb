//! Attach a host block to one `SharedArrayBuffer` and all its views.
#![no_std]

use core::convert::Infallible;

use jillclimb_buffers::{BindError, BufferHost, BufferId, Buffers, SharedId};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_policy::{Budget, Fault, Stop};
use jillclimb_value::{ObjectId, Value};

/// Only an isolated argument can request attachment. A live external block
/// exposes its checked host-local key, never an ordinary byte slice.
pub enum SharedArgument<'a> {
    Isolated(IsolatedShared<'a>),
    Bound(SharedId),
}

impl<'a> SharedArgument<'a> {
    pub fn get<H>(
        host: &H,
        heap: &Heap<H>,
        buffers: &'a Buffers<H>,
        args: &[Value],
        index: usize,
        pending: &'a mut Option<SharedRequest>,
    ) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost,
    {
        let Some(&Value::Object(object)) = args.get(index) else {
            return Ok(None);
        };
        let ObjectKind::ArrayBuffer(buffer) = heap.kind(object)? else {
            return Ok(None);
        };
        if let Some(key) = buffers.shared_id(host, buffer)? {
            return Ok(Some(Self::Bound(key)));
        }
        let (shape, bytes) = buffers.get(buffer)?;
        if !shape.is_shared() {
            return Ok(None);
        }
        let maximum = if shape.is_fixed_length() {
            None
        } else {
            Some(shape.max_byte_length())
        };
        Ok(Some(Self::Isolated(IsolatedShared {
            argument: Argument {
                index,
                object,
                buffer,
            },
            pending,
            bytes,
            maximum,
        })))
    }
}

/// Read-only bytes borrowed for this host call. The host can initialize
/// a fresh block before returning a grant. Attachment discards these bytes.
pub struct IsolatedShared<'a> {
    argument: Argument,
    pending: &'a mut Option<SharedRequest>,
    bytes: &'a [u8],
    maximum: Option<usize>,
}

impl IsolatedShared<'_> {
    pub const fn bytes(&self) -> &[u8] {
        self.bytes
    }

    /// A fixed-length buffer has no maximum option.
    pub const fn maximum(&self) -> Option<usize> {
        self.maximum
    }

    /// Ask to attach this exact argument. The response conveys no authority
    /// without a current grant, checked again when the host call returns.
    pub const fn bind(self, key: SharedId) -> SharedRequest {
        let request = SharedRequest {
            argument: self.argument,
            key,
        };
        *self.pending = Some(request);
        request
    }
}

/// The current call must propose this request. A matching object ID,
/// whether from another realm or a previous call, grants nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedRequest {
    argument: Argument,
    key: SharedId,
}

impl SharedRequest {
    /// Recheck the argument, including its backing, after host suspension.
    /// An idle embedder alone may rebind dormant snapshot identities.
    pub async fn apply<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        buffers: &mut Buffers<H>,
        args: &[Value],
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost + BufferHost,
    {
        self.attach(host, budget, heap, buffers, args)
            .await
            .map_err(|error| match error.reason() {
                Ok(reason) => Fault::SharedBinding(reason),
                Err(fault) => fault.widen(),
            })
    }

    async fn attach<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        buffers: &mut Buffers<H>,
        args: &[Value],
    ) -> Result<ObjectId, BindError<Infallible>>
    where
        H: HeapHost + BufferHost,
    {
        let Argument {
            index,
            object,
            buffer,
        } = self.argument;
        if args.get(index) != Some(&Value::Object(object)) {
            return Err(BindError::WrongArgument);
        }
        let id = eligible(host, budget, heap, object).await?;
        if id != buffer {
            return Err(BindError::WrongArgument);
        }
        if buffers.shared_id(host, id)?.is_some() {
            return Err(BindError::AlreadyBound);
        }
        buffers.bind(host, budget, id, self.key).await?;
        Ok(object)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Argument {
    index: usize,
    object: ObjectId,
    buffer: BufferId,
}

/// Registrations belong to a block and byte offset. Replacing a block
/// with an outstanding local wait would orphan the waiter.
pub async fn eligible<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
) -> Result<BufferId, BindError<Infallible>>
where
    H: HeapHost,
{
    budget.poll(host).map_err(Stop::fault)?;
    let ObjectKind::ArrayBuffer(id) = heap.kind_compact(object)? else {
        return Err(BindError::WrongKind);
    };
    for slot in 0..heap.slot_count_compact()? {
        budget.fuel(host, 1).await.map_err(Stop::fault)?;
        if let Some(ObjectKind::Promise(promise)) = heap.object_at_compact(slot)?
            && promise.waiter().is_some_and(|wait| wait.buffer == object)
        {
            return Err(BindError::PendingWait);
        }
    }
    Ok(id)
}
