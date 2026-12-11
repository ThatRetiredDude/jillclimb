//! Ordered bulk transfers between byte blocks and integer-indexed views.
#![no_std]

use core::ops::Range;
use core::pin::pin;

use jillclimb_binary::{ByteOrder, ElementType, Numeric};
use jillclimb_buffers::{BufferHost, BufferId, Buffers};
use jillclimb_heap_storage::Storage;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_typed_array::{Buffer, TypedArray};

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
        let shared = self.check_target(host, buffers)?;
        let shape = buffers.shape(host, source.id)?;
        if shape.is_detached()
            || source.end > shape.byte_length()
            || source.count()? != self.count()?
            || source.element.is_bigint() != self.element.is_bigint()
        {
            return Err(Fault::InvalidState);
        }
        let same = buffers.same_block(host, source.id, self.id)?;
        let backwards = match overlap {
            Overlap::Forward | Overlap::Clone => false,
            Overlap::Within => {
                if !same || self.element != source.element {
                    return Err(Fault::InvalidState);
                }
                source.start < self.start && self.start < source.end
            }
        };
        // Equal-kind shared copies use ordered Uint8 accesses. Aligned
        // isolated elements can be copied as a unit, even on overlap.
        let (target, source) = if shared && self.element == source.element {
            (self.raw(), source.raw())
        } else {
            (self, source)
        };
        if shared && same && overlap == Overlap::Clone {
            return pin!(
                target.replace(host, budget, buffers, |original, bytes, budget| {
                    let scratch = Self {
                        start: 0,
                        end: bytes.len(),
                        ..target
                    };
                    let mut writes = Writes {
                        host,
                        target: scratch,
                        output: Output::Local { original, bytes },
                    };
                    writes.copy(budget, source, false, backwards)
                })
            )
            .await;
        }
        pin!(target.edit(host, budget, buffers, |writes, budget| {
            writes.copy(budget, source, same && overlap != Overlap::Clone, backwards)
        }))
        .await
    }

    /// Stage isolated edits as a transaction. In external storage each
    /// write is observable separately and never uses a stale replacement.
    pub async fn edit<H, T>(
        self,
        host: &H,
        budget: &mut Budget,
        buffers: &mut Buffers<H>,
        edit: impl FnOnce(&mut Writes<'_, H>, &mut Budget) -> Result<T, Fault<H::Error>>,
    ) -> Result<T, Fault<H::Error>>
    where
        H: BufferHost,
    {
        if self.check_target(host, buffers)? {
            let mut writes = Writes {
                host,
                target: self,
                output: Output::Shared(buffers),
            };
            return edit(&mut writes, budget);
        }
        pin!(
            buffers.update(host, budget, self.id, |original, bytes, budget| {
                let mut writes = Writes {
                    host,
                    target: self,
                    output: Output::Local { original, bytes },
                };
                edit(&mut writes, budget)
            })
        )
        .await
    }

    /// Finish all fallible decoding or alias copying before the first
    /// shared store. Never write back bytes outside this exact span.
    pub async fn replace<H>(
        self,
        host: &H,
        budget: &mut Budget,
        buffers: &mut Buffers<H>,
        write: impl FnOnce(&Buffers<H>, &mut [u8], &mut Budget) -> Result<(), Fault<H::Error>>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: BufferHost,
    {
        if !self.check_target(host, buffers)? {
            return pin!(
                buffers.update(host, budget, self.id, |original, data, meter| {
                    write(
                        original,
                        data.get_mut(self.range()).ok_or(Fault::Capacity)?,
                        meter,
                    )
                })
            )
            .await;
        }
        let size = self.range().len();
        budget.charge_fuel(host, size).await?;
        let (bytes, mut memory) =
            pin!(budget.storage(host, size, || host.buffer_bytes(size))).await?;
        let mut storage = Storage::accepted(bytes, size);
        let out = storage.write()?;
        for chunk in out.chunks_mut(1024) {
            memory.check(host)?;
            chunk.fill(0);
        }
        write(buffers, out, &mut memory)?;
        // No suspension after staging. An interruption can only stop later
        // accesses. Rolling back published stores would erase racing writes.
        let count = self.count()?;
        memory.charge_fuel(host, count).await?;
        for (i, bytes) in (0..count).zip(out.chunks_exact(self.element.size())) {
            buffers.write(host, &mut memory, self.id, self.at(i)?, bytes)?;
        }
        Ok(())
    }

    fn check_target<H>(self, host: &H, buffers: &Buffers<H>) -> Result<bool, Fault<H::Error>>
    where
        H: BufferHost,
    {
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
    Within,
    Clone,
}

/// Access to exactly one destination for the duration of an edit.
pub struct Writes<'a, H: BufferHost> {
    host: &'a H,
    target: Span,
    output: Output<'a, H>,
}

impl<H: BufferHost> Writes<'_, H> {
    pub fn set(
        &mut self,
        budget: &mut Budget,
        index: usize,
        value: Numeric,
    ) -> Result<(), Fault<H::Error>> {
        let element = self.target.element;
        let mut raw = [0; 8];
        let bytes = raw.get_mut(..element.size()).ok_or(Fault::InvalidState)?;
        element
            .set(bytes, ByteOrder::Little, value)
            .map_err(|_| Fault::InvalidState)?;
        self.write(budget, index, bytes)
    }

    /// Read both ends before writing lower, then upper. Never overwrite
    /// another agent's writes to the middle of an odd-length view.
    pub fn reverse(&mut self, budget: &mut Budget) -> Result<(), Fault<H::Error>> {
        let size = self.target.element.size();
        let mut a = [0; 8];
        let mut b = [0; 8];
        let left = a.get_mut(..size).ok_or(Fault::InvalidState)?;
        let right = b.get_mut(..size).ok_or(Fault::InvalidState)?;
        let mut indices = 0..self.target.count()?;
        budget.charge(self.host, Resource::Fuel, indices.len())?;
        while let (Some(lower), Some(upper)) = (indices.next(), indices.next_back()) {
            self.read(self.target, lower, true, left)?;
            self.read(self.target, upper, true, right)?;
            self.write(budget, lower, right)?;
            self.write(budget, upper, left)?;
        }
        Ok(())
    }

    fn copy(
        &mut self,
        budget: &mut Budget,
        source: Span,
        read_edits: bool,
        backwards: bool,
    ) -> Result<(), Fault<H::Error>> {
        let mut indices = 0..self.target.count()?;
        budget.charge(self.host, Resource::Fuel, indices.len())?;
        let mut storage = [0; 8];
        let raw = storage
            .get_mut(..source.element.size())
            .ok_or(Fault::InvalidState)?;
        while let Some(index) = if backwards {
            indices.next_back()
        } else {
            indices.next()
        } {
            self.read(source, index, read_edits, raw)?;
            if source.element == self.target.element {
                self.write(budget, index, raw)?;
            } else {
                let value = source
                    .element
                    .get(raw, ByteOrder::Little)
                    .map_err(|_| Fault::InvalidState)?;
                self.set(budget, index, value)?;
            }
        }
        Ok(())
    }

    fn read(
        &self,
        source: Span,
        index: usize,
        read_edits: bool,
        out: &mut [u8],
    ) -> Result<(), Fault<H::Error>> {
        let range = source.at(index)?;
        match &self.output {
            Output::Local { original, bytes } if read_edits => {
                if range.len() != out.len() {
                    return Err(Fault::InvalidState);
                }
                // A shorter destination wrapper stages only its prefix.
                // Read any untouched suffix from the source's own extent.
                if range.end > bytes.len() {
                    original.read(self.host, source.id, range.clone(), out)?;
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
            Output::Local { original, .. } => original.read(self.host, source.id, range, out),
            Output::Shared(store) => store.read(self.host, source.id, range, out),
        }
    }

    fn write(
        &mut self,
        budget: &mut Budget,
        index: usize,
        src: &[u8],
    ) -> Result<(), Fault<H::Error>> {
        let range = self.target.at(index)?;
        match &mut self.output {
            Output::Local { bytes, .. } => {
                budget.check(self.host)?;
                let slot = bytes.get_mut(range).ok_or(Fault::Capacity)?;
                if slot.len() != src.len() {
                    return Err(Fault::InvalidState);
                }
                slot.copy_from_slice(src);
                Ok(())
            }
            Output::Shared(store) => store.write(self.host, budget, self.target.id, range, src),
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
