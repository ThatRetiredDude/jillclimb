//! Checked `DataView` receivers and element accesses across guest coercions.
#![no_std]

use core::ops::Range;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_binary::{ByteOrder, ElementType, Numeric};
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffers::{BufferHost, BufferId};
use jillclimb_call::{Call, ErrorKind};
use jillclimb_heap::{HeapHost, ObjectKind};
use jillclimb_policy::Fault;
use jillclimb_typed_array::DataView;
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::{PendingElement, Views};

#[derive(Clone, Copy, Debug)]
pub struct Getter {
    target: PendingElement,
    endian: Value,
}

impl Getter {
    pub fn new<H>(
        state: &mut Views<'_, H>,
        call: Call<'_>,
        element: ElementType,
    ) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let Receiver { object, .. } = receiver(state, call)?;
        Ok(Self {
            target: PendingElement::new(state, object, element)?,
            endian: call.arg(1),
        })
    }

    pub const fn target(&self) -> &PendingElement {
        &self.target
    }

    pub fn get<H>(
        self,
        state: &mut Views<'_, H>,
        index: usize,
    ) -> Result<Numeric, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let object = self.target.enter(state)?;
        let Location { id, span, order } = self.location(state, object, index)?;
        let mut raw = self.target.element().zero();
        state.buffers.read(state.host, id, span, raw.bytes_mut())?;
        Ok(raw.decode(order))
    }

    fn location<H>(
        self,
        state: &mut Views<'_, H>,
        object: ObjectId,
        index: usize,
    ) -> Result<Location, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let element = self.target.element();
        let order = if element.size() == 1 || jillclimb_coerce::to_boolean(state.heap, self.endian)?
        {
            ByteOrder::Little
        } else {
            ByteOrder::Big
        };
        let ObjectKind::DataView { buffer, view } = state.heap.kind(object)? else {
            return Err(Fault::InvalidState.into());
        };
        let backing = state.inputs().buffer(Value::Object(buffer))?;
        let span = view.access(backing.shape, index, element)?;
        Ok(Location {
            id: backing.id,
            span,
            order,
        })
    }
}

struct Location {
    id: BufferId,
    span: Range<usize>,
    order: ByteOrder,
}

/// The sealed setter carries the early mutability check through both
/// conversions. Detachment and bounds are still checked at the access.
#[derive(Clone, Copy, Debug)]
pub struct Setter(Getter);

impl Setter {
    pub fn new<H>(
        state: &mut Views<'_, H>,
        call: Call<'_>,
        element: ElementType,
    ) -> Result<Self, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let Receiver { object, buffer, .. } = receiver(state, call)?;
        if state
            .inputs()
            .buffer(Value::Object(buffer))?
            .shape
            .is_immutable()
        {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        Ok(Self(Getter {
            target: PendingElement::new(state, object, element)?,
            endian: call.arg(2),
        }))
    }

    pub const fn target(&self) -> &PendingElement {
        &self.0.target
    }

    pub fn set<H>(
        self,
        state: &mut Views<'_, H>,
        index: usize,
        value: Value,
    ) -> Result<(), Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let object = self.0.target.enter(state)?;
        let mut raw = self.0.target.element().zero();
        state.encode(&mut raw, value)?;
        let Location { id, span, order } = self.0.location(state, object, index)?;
        raw.reorder(order);
        state
            .buffers
            .write(state.host, state.budget, id, span, raw.bytes())?;
        Ok(())
    }
}

pub struct Receiver {
    object: ObjectId,
    pub buffer: ObjectId,
    pub view: DataView,
}

pub fn receiver<H>(state: &Views<'_, H>, call: Call<'_>) -> Result<Receiver, Failure<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    if call.new_target.is_some() {
        return Err(Failure::Guest(ErrorKind::Type));
    }
    let Value::Object(object) = call.receiver else {
        return Err(Failure::Guest(ErrorKind::Type));
    };
    let ObjectKind::DataView { buffer, view } = state.heap.kind(object)? else {
        return Err(Failure::Guest(ErrorKind::Type));
    };
    Ok(Receiver {
        object,
        buffer,
        view,
    })
}
