//! Ordered bulk transfers between byte blocks and integer-indexed views.
#![no_std]

use core::ops::Range;
use core::pin::pin;

use jillclimb_binary::{ByteOrder, Element, ElementType, Input, Numeric};
use jillclimb_buffers::{BufferHost, BufferId, Buffers};
use jillclimb_heap_storage::Storage;
use jillclimb_policy::{Budget, Fault, Limit, Resource};
use jillclimb_typed_array::{Buffer, TypedArray};

const SWAP_ELEMENTS: usize = 2;
const CHUNK_ELEMENTS: usize = 256;

/// The requested range stays fixed across growth. It contains no backing
/// reference or grant. Each access checks the actual store anew.
#[derive(Clone, Copy)]
pub struct Span {
    id: BufferId,
    start: usize,
    end: usize,
    element: ElementType,
}

impl Span {
    pub fn bytes<E>(id: BufferId, start: usize, count: usize) -> Result<Self, Fault<E>> {
        Ok(Self {
            id,
            start,
            end: start.checked_add(count).ok_or(Fault::Overflow)?,
            element: ElementType::Uint8,
        })
    }

    pub fn elements<E>(
        id: BufferId,
        view: TypedArray,
        shape: Buffer,
        first: usize,
        count: usize,
    ) -> Result<Self, Fault<E>> {
        let element = view.element();
        let bounds = view.bounds(shape).map_err(|_| Fault::InvalidState)?;
        let offset = first.checked_mul(element.size()).ok_or(Fault::Overflow)?;
        let size = count.checked_mul(element.size()).ok_or(Fault::Overflow)?;
        let start = bounds.start.checked_add(offset).ok_or(Fault::Overflow)?;
        let end = start.checked_add(size).ok_or(Fault::Overflow)?;
        if end > bounds.end {
            return Err(Fault::InvalidState);
        }
        Ok(Self {
            id,
            start,
            end,
            element,
        })
    }

    /// A custom slice result can alias its source. Slice reads preceding
    /// writes, copyWithin changes direction and set takes a copy first.
    pub async fn copy_from<H>(
        self,
        host: &H,
        budget: &mut Budget,
        buffers: &mut Buffers<H>,
        source: Self,
        overlap: Overlap,
    ) -> Result<(), Fault<H::Error>>
    where
        H: BufferHost,
    {
        let shared = self.check_target(host, budget, buffers)?;
        let shape = buffers.shape(host, source.id)?;
        if shape.is_detached()
            || source.end > shape.byte_length()
            || source.count()? != self.count()?
            || source.element.is_bigint() != self.element.is_bigint()
        {
            return Err(Fault::InvalidState);
        }
        let same = buffers.same_block(host, source.id, self.id)?;
        // Equal-kind shared copies use ordered Uint8 accesses. Aligned
        // isolated elements can be copied as a unit, even on overlap.
        let (target, source) = if shared && self.element == source.element {
            (self.raw(), source.raw())
        } else {
            (self, source)
        };
        let order = if same && overlap == Overlap::Forward {
            Order::Forward
        } else {
            Order::Original
        };
        let op = Operation::Copy(source, order);
        if shared && same && overlap == Overlap::Clone {
            return pin!(
                target.stage(host, budget, buffers, async |original, bytes, meter| {
                    let scratch = Self {
                        start: 0,
                        end: bytes.len(),
                        ..target
                    };
                    let mut transfer =
                        Transfer::new(host, scratch, Output::Local { original, bytes })?;
                    pin!(transfer.run(meter, op)).await
                })
            )
            .await;
        }
        pin!(target.run(host, budget, buffers, op)).await
    }

    pub async fn reverse<H>(
        self,
        host: &H,
        budget: &mut Budget,
        buffers: &mut Buffers<H>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: BufferHost,
    {
        pin!(self.run(host, budget, buffers, Operation::Reverse)).await
    }

    pub async fn fill<H>(
        self,
        host: &H,
        budget: &mut Budget,
        buffers: &mut Buffers<H>,
        value: Numeric,
    ) -> Result<(), Fault<H::Error>>
    where
        H: BufferHost,
    {
        let mut raw = self.element.zero();
        raw.set(value).map_err(|_| Fault::InvalidState)?;
        pin!(self.run(host, budget, buffers, Operation::Fill(raw))).await
    }

    /// Convert exactly once in source order. A guest error preserves the
    /// prefix. Settle any conversion debt before publishing the next value.
    pub async fn assign<H, E>(
        self,
        host: &H,
        budget: &mut Budget,
        buffers: &mut Buffers<H>,
        mut convert: impl FnMut(&mut Budget, usize, Input<'_>) -> Result<Result<(), E>, Fault<H::Error>>,
    ) -> Result<Option<E>, Fault<H::Error>>
    where
        H: BufferHost,
    {
        pin!(self.edit(host, budget, buffers, async |transfer, meter| {
            while !transfer.remaining.is_empty() {
                let mut value = self.element.zero();
                let converted = convert(meter, transfer.remaining.start, value.input());
                match &transfer.output {
                    Output::Local { original, .. } => original.check_payer::<H::Error>(meter)?,
                    Output::Shared(store) => store.check_payer::<H::Error>(meter)?,
                }
                if let Err(error) = converted? {
                    return Ok(Some(error));
                }
                let chunk = pin!(transfer.fund(meter, Operation::Assign(value))).await?;
                chunk.apply()?;
            }
            Ok(None)
        }))
        .await
    }

    async fn run<H>(
        self,
        host: &H,
        budget: &mut Budget,
        buffers: &mut Buffers<H>,
        op: Operation<'_>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: BufferHost,
    {
        pin!(self.edit(host, budget, buffers, async |transfer, meter| {
            pin!(transfer.run(meter, op)).await
        }))
        .await
    }

    /// Only private replacements may be borrowed across suspension. Shared
    /// edits retain the store identity and acquire each lane at access time.
    async fn edit<H, T>(
        self,
        host: &H,
        budget: &mut Budget,
        buffers: &mut Buffers<H>,
        edit: impl AsyncFnOnce(&mut Transfer<'_, H>, &mut Budget) -> Result<T, Fault<H::Error>>,
    ) -> Result<T, Fault<H::Error>>
    where
        H: BufferHost,
    {
        if self.check_target(host, budget, buffers)? {
            let mut transfer = Transfer::new(host, self, Output::Shared(buffers))?;
            return pin!(edit(&mut transfer, budget)).await;
        }
        pin!(
            buffers.update_async(host, budget, self.id, async |original, bytes, meter| {
                let mut transfer = Transfer::new(host, self, Output::Local { original, bytes })?;
                pin!(edit(&mut transfer, meter)).await
            })
        )
        .await
    }

    /// Decoders can only mutate a private slice limited to the exact span.
    pub async fn replace<H>(
        self,
        host: &H,
        budget: &mut Budget,
        buffers: &mut Buffers<H>,
        write: impl FnOnce(&mut [u8], &mut Budget) -> Result<(), Fault<H::Error>>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: BufferHost,
    {
        if !self.check_target(host, budget, buffers)? {
            return pin!(buffers.update(host, budget, self.id, |_, data, meter| {
                write(data.get_mut(self.range()).ok_or(Fault::Capacity)?, meter)
            }))
            .await;
        }
        pin!(self.stage(host, budget, buffers, async |_, bytes, meter| {
            write(bytes, meter)
        }))
        .await
    }

    /// Finish alias reads or decoding before the first shared store. Never
    /// roll back a published prefix over racing writes.
    async fn stage<H>(
        self,
        host: &H,
        budget: &mut Budget,
        buffers: &mut Buffers<H>,
        write: impl AsyncFnOnce(&Buffers<H>, &mut [u8], &mut Budget) -> Result<(), Fault<H::Error>>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: BufferHost,
    {
        let size = self.range().len();
        budget.charge_fuel(host, size).await?;
        let (bytes, mut memory) =
            pin!(budget.storage(host, size, || host.buffer_bytes(size))).await?;
        let mut storage = Storage::accepted(bytes, size);
        let out = storage.write()?;
        for chunk in out.chunks_mut(CHUNK_ELEMENTS) {
            memory.check(host)?;
            chunk.fill(0);
        }
        pin!(write(buffers, out, &mut memory)).await?;
        let mut transfer = Transfer::new(host, self, Output::Shared(buffers))?;
        pin!(transfer.run(&mut memory, Operation::Publish(out))).await
    }

    fn check_target<H>(
        self,
        host: &H,
        budget: &Budget,
        buffers: &Buffers<H>,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: BufferHost,
    {
        buffers.check_payer(budget)?;
        let shape = buffers.shape(host, self.id)?;
        if shape.is_immutable() || shape.is_detached() || self.end > shape.byte_length() {
            return Err(Fault::InvalidState);
        }
        Ok(buffers.shared_id(host, self.id)?.is_some())
    }

    const fn raw(self) -> Self {
        Self {
            element: ElementType::Uint8,
            ..self
        }
    }

    fn count<E>(self) -> Result<usize, Fault<E>> {
        self.range()
            .len()
            .checked_div(self.element.size())
            .ok_or(Fault::InvalidState)
    }

    const fn range(self) -> Range<usize> {
        self.start..self.end
    }

    fn at<E>(self, index: usize) -> Result<Range<usize>, Fault<E>> {
        let width = self.element.size();
        let offset = index.checked_mul(width).ok_or(Fault::Overflow)?;
        let start = self.start.checked_add(offset).ok_or(Fault::Overflow)?;
        let end = start.checked_add(width).ok_or(Fault::Overflow)?;
        if end > self.end {
            return Err(Fault::InvalidState);
        }
        Ok(start..end)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Overlap {
    Forward,
    Clone,
}

/// Two ranges in a single view. Neither the element type, backing identity
/// nor count can differ. The store may still detach or shrink before copying.
#[derive(Clone, Copy)]
pub struct Within {
    target: Span,
    start: usize,
    end: usize,
}

impl Within {
    pub fn new<E>(
        id: BufferId,
        view: TypedArray,
        shape: Buffer,
        to: usize,
        from: usize,
        count: usize,
    ) -> Result<Self, Fault<E>> {
        let target = Span::elements(id, view, shape, to, count)?;
        let source = Span::elements(id, view, shape, from, count)?;
        Ok(Self {
            target,
            start: source.start,
            end: source.end,
        })
    }

    pub async fn copy<H>(
        self,
        host: &H,
        budget: &mut Budget,
        buffers: &mut Buffers<H>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: BufferHost,
    {
        let target = self.target;
        let extent = Span {
            start: self.start.min(target.start),
            end: self.end.max(target.end),
            ..target
        };
        let shared = extent.check_target(host, budget, buffers)?;
        // Shared copies use ordered byte accesses, including on overlap.
        let target = if shared { target.raw() } else { target };
        let source = Span {
            start: self.start,
            end: self.end,
            ..target
        };
        let order = if self.start < target.start && target.start < self.end {
            Order::Backward
        } else {
            Order::Forward
        };
        pin!(target.run(host, budget, buffers, Operation::Copy(source, order))).await
    }
}

#[derive(Clone, Copy)]
enum Order {
    Original,
    Forward,
    Backward,
}

#[derive(Clone, Copy)]
enum Operation<'a> {
    Copy(Span, Order),
    Fill(Element),
    Assign(Element),
    Reverse,
    Publish(&'a [u8]),
}

struct Transfer<'a, H: BufferHost> {
    host: &'a H,
    target: Span,
    output: Output<'a, H>,
    remaining: Range<usize>,
}

impl<'a, H: BufferHost> Transfer<'a, H> {
    fn new(host: &'a H, target: Span, output: Output<'a, H>) -> Result<Self, Fault<H::Error>> {
        Ok(Self {
            host,
            target,
            output,
            remaining: 0..target.count()?,
        })
    }

    async fn run(&mut self, budget: &mut Budget, op: Operation<'_>) -> Result<(), Fault<H::Error>> {
        while !self.remaining.is_empty() {
            let chunk = pin!(self.fund(budget, op)).await?;
            chunk.apply()?;
        }
        Ok(())
    }

    async fn fund<'b>(
        &'b mut self,
        budget: &'b mut Budget,
        op: Operation<'b>,
    ) -> Result<FundedChunk<'b, 'a, H>, Fault<H::Error>> {
        let available = match budget.policy().limit(Resource::Fuel) {
            Limit::Finite(n) => n.saturating_sub(budget.used(Resource::Fuel)),
            Limit::Unlimited => CHUNK_ELEMENTS,
        };
        let left = self.remaining.len();
        let count = available.clamp(1, CHUNK_ELEMENTS).min(left);
        // A swap pays for both stores before reading either element. The
        // unpaired middle element keeps its charge but needs no access.
        let count = match op {
            Operation::Assign(_) => 1,
            Operation::Reverse if count < left && !count.is_multiple_of(SWAP_ELEMENTS) => {
                count.saturating_sub(1).max(SWAP_ELEMENTS)
            }
            Operation::Copy(..)
            | Operation::Fill(_)
            | Operation::Publish(_)
            | Operation::Reverse => count,
        };
        budget.charge_fuel(self.host, count).await?;
        Ok(FundedChunk {
            transfer: self,
            budget,
            op,
            count,
        })
    }
}

/// The exclusive cursor borrow binds this payment to one range and operation.
/// Applying it consumes the payment. No shared lane survives a wait.
#[must_use]
struct FundedChunk<'b, 'a, H: BufferHost> {
    transfer: &'b mut Transfer<'a, H>,
    budget: &'b mut Budget,
    op: Operation<'b>,
    count: usize,
}

impl<H: BufferHost> FundedChunk<'_, '_, H> {
    fn apply(mut self) -> Result<(), Fault<H::Error>> {
        let end = self
            .transfer
            .remaining
            .len()
            .checked_sub(self.count)
            .ok_or(Fault::InvalidState)?;
        while self.transfer.remaining.len() > end {
            let index = if matches!(self.op, Operation::Copy(_, Order::Backward)) {
                self.transfer.remaining.next_back()
            } else {
                self.transfer.remaining.next()
            }
            .ok_or(Fault::InvalidState)?;
            match self.op {
                Operation::Fill(value) | Operation::Assign(value) => {
                    self.write(index, value.bytes())?
                }
                Operation::Copy(source, order) => self.copy(source, order, index)?,
                Operation::Publish(bytes) => {
                    let width = self.transfer.target.element.size();
                    let start = index.checked_mul(width).ok_or(Fault::Overflow)?;
                    let end = start.checked_add(width).ok_or(Fault::Overflow)?;
                    self.write(index, bytes.get(start..end).ok_or(Fault::Capacity)?)?;
                }
                Operation::Reverse => {
                    if let Some(upper) = self.transfer.remaining.next_back() {
                        self.swap(index, upper)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn swap(&mut self, lower: usize, upper: usize) -> Result<(), Fault<H::Error>> {
        let target = self.transfer.target;
        let mut a = target.element.zero();
        let mut b = target.element.zero();
        self.read(target, lower, true, a.bytes_mut())?;
        self.read(target, upper, true, b.bytes_mut())?;
        self.write(lower, b.bytes())?;
        self.write(upper, a.bytes())
    }

    fn copy(&mut self, source: Span, order: Order, index: usize) -> Result<(), Fault<H::Error>> {
        let mut raw = source.element.zero();
        self.read(
            source,
            index,
            !matches!(order, Order::Original),
            raw.bytes_mut(),
        )?;
        let target = self.transfer.target.element;
        if source.element == target {
            self.write(index, raw.bytes())
        } else {
            let mut encoded = target.zero();
            encoded
                .set(raw.decode(ByteOrder::Little))
                .map_err(|_| Fault::InvalidState)?;
            self.write(index, encoded.bytes())
        }
    }

    fn read(
        &self,
        source: Span,
        index: usize,
        read_edits: bool,
        out: &mut [u8],
    ) -> Result<(), Fault<H::Error>> {
        let range = source.at(index)?;
        match &self.transfer.output {
            Output::Local { original, bytes } if read_edits => {
                if range.len() != out.len() {
                    return Err(Fault::InvalidState);
                }
                // A shorter destination wrapper stages only its prefix.
                // Read any untouched suffix from the source's own extent.
                if range.end > bytes.len() {
                    original.read(self.transfer.host, source.id, range.clone(), out)?;
                }
                if range.start < bytes.len() {
                    let data = bytes
                        .get(range.start..range.end.min(bytes.len()))
                        .ok_or(Fault::Capacity)?;
                    out.get_mut(..data.len())
                        .ok_or(Fault::InvalidState)?
                        .copy_from_slice(data);
                }
                Ok(())
            }
            Output::Local { original, .. } => {
                original.read(self.transfer.host, source.id, range, out)
            }
            Output::Shared(store) => store.read(self.transfer.host, source.id, range, out),
        }
    }

    fn write(&mut self, index: usize, src: &[u8]) -> Result<(), Fault<H::Error>> {
        let range = self.transfer.target.at(index)?;
        match &mut self.transfer.output {
            Output::Local { bytes, .. } => {
                self.budget.check(self.transfer.host)?;
                let slot = bytes.get_mut(range).ok_or(Fault::Capacity)?;
                if slot.len() != src.len() {
                    return Err(Fault::InvalidState);
                }
                slot.copy_from_slice(src);
                Ok(())
            }
            Output::Shared(store) => store.write(
                self.transfer.host,
                self.budget,
                self.transfer.target.id,
                range,
                src,
            ),
        }
    }
}

enum Output<'a, H: BufferHost> {
    Local {
        original: &'a Buffers<H>,
        bytes: &'a mut [u8],
    },
    Shared(&'a mut Buffers<H>),
}
