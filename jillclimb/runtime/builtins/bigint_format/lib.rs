//! Format `BigInt` text in checked temporary or realm storage.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_bigint::{BigInt, Error};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::StringId;

#[derive(Clone, Copy)]
enum Style {
    Radix(u8),
    English,
}

impl Style {
    const fn radix(self) -> u8 {
        match self {
            Self::Radix(radix) => radix,
            Self::English => 10,
        }
    }

    fn separators(self, len: usize, negative: bool) -> usize {
        match self {
            Self::Radix(_) => 0,
            Self::English => len
                .saturating_sub(usize::from(negative))
                .div_ceil(3)
                .saturating_sub(1),
        }
    }

    async fn intern<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: BigInt<'_>,
    ) -> Result<StringId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let capacity = self.capacity(value)?;
        pin!(heap.reserve(host, budget, 1, capacity)).await?;
        self.create(host, budget, heap, value, capacity)
    }

    fn create<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: BigInt<'_>,
        capacity: usize,
    ) -> Result<StringId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.create_string(host, budget, capacity, |_, output, budget| {
            self.write(host, budget, value, output)
        })
    }

    fn capacity<E>(self, value: BigInt<'_>) -> Result<usize, Fault<E>> {
        let radix = self.radix();
        let len = match jillclimb_bigint_convert::format_capacity(value, radix) {
            Ok(len) => len,
            Err(Error::SizeOverflow) => return Err(Fault::Overflow),
            Err(_) => return Err(Fault::InvalidState),
        };
        len.checked_add(self.separators(len, value.negative()))
            .ok_or(Fault::Overflow)
    }

    fn write<H>(
        self,
        host: &H,
        budget: &mut Budget,
        value: BigInt<'_>,
        output: &mut [u16],
    ) -> Result<usize, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut tick = || budget.charge(host, Resource::Fuel, 1);
        let len = match jillclimb_bigint_convert::format(value, self.radix(), output, &mut tick) {
            Ok(text) => text.len(),
            Err(Error::Interrupted(cause)) => return Err(cause),
            Err(Error::SizeOverflow) => return Err(Fault::Overflow),
            Err(Error::Capacity) => return Err(Fault::Capacity),
            Err(_) => return Err(Fault::InvalidState),
        };
        let groups = self.separators(len, value.negative());
        let end = len.checked_add(groups).ok_or(Fault::Overflow)?;
        let mut src = len;
        let mut dest = end;
        // Move complete triples from the back. The leading digits and
        // any minus sign stay at their original positions.
        for _ in 0..groups {
            tick()?;
            src = src.checked_sub(3).ok_or(Fault::InvalidState)?;
            dest = dest.checked_sub(4).ok_or(Fault::InvalidState)?;
            let &[a, b, c] = output
                .get(src..)
                .and_then(<[_]>::first_chunk)
                .ok_or(Fault::Capacity)?;
            let group = output
                .get_mut(dest..)
                .and_then(<[_]>::first_chunk_mut)
                .ok_or(Fault::Capacity)?;
            *group = [u16::from(b','), a, b, c];
        }
        Ok(end)
    }
}

/// Shared by `ToString` and `BigInt.prototype.toString`. The caller checks
/// the guest radix before narrowing it to a byte.
pub async fn format<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: BigInt<'_>,
    radix: u8,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(Style::Radix(radix).intern(host, budget, heap, value)).await
}

/// UTF-16 capacity needed by `format_in`. The spelling may be shorter.
pub fn capacity<E>(value: BigInt<'_>, radix: u8) -> Result<usize, Fault<E>> {
    Style::Radix(radix).capacity(value)
}

/// Format into a previously reserved slot and UTF-16 buffer. This can
/// stage a transient property key inside a heap batch without suspending.
pub fn format_in<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: BigInt<'_>,
    radix: u8,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let capacity = capacity(value, radix)?;
    Style::Radix(radix).create(host, budget, heap, value, capacity)
}

/// Write a decimal spelling into reserved storage. The returned prefix
/// contains only the initialized sign and digits.
pub fn decimal<'a, H>(
    host: &H,
    budget: &mut Budget,
    value: BigInt<'_>,
    output: &'a mut [u16],
) -> Result<&'a [u16], Fault<H::Error>>
where
    H: HeapHost,
{
    let length = Style::Radix(10).write(host, budget, value, output)?;
    output.get(..length).ok_or(Fault::Capacity)
}

/// Borrow a decimal spelling without interning it. The temporary storage
/// remains charged through the callback and is released before completion.
pub async fn with_decimal<H, T>(
    host: &H,
    budget: &mut Budget,
    value: BigInt<'_>,
    read: impl FnOnce(&mut Budget, &[u16]) -> Result<T, Fault<H::Error>>,
) -> Result<T, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let size = capacity(value, 10)?;
    let (storage, mut guard) = pin!(budget.storage(host, size, || host.string_units(size))).await?;
    let mut buffer = storage;
    let units = buffer.as_mut();
    guard.check(host)?;
    if units.len() != size {
        return Err(Fault::Capacity);
    }
    let digits = decimal(host, &mut guard, value, units)?;
    let result = read(&mut guard, digits);
    drop(buffer);
    guard.check(host)?;
    result
}

/// Format an integer with the English default locale and no options.
pub async fn english<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: BigInt<'_>,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    pin!(Style::English.intern(host, budget, heap, value)).await
}

/// Concatenate with a string in one publication, without interning the
/// integer's decimal spelling as a temporary value.
pub async fn concatenate<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: BigInt<'_>,
    other: StringId,
    integer_first: bool,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let style = Style::Radix(10);
    let capacity = style
        .capacity(value)?
        .checked_add(heap.string(other)?.len())
        .ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, budget, 1, capacity)).await?;
    heap.create_string(host, budget, capacity, |strings, output, budget| {
        let units = strings.get(other).ok_or(Fault::InvalidState)?;
        let digits = if integer_first {
            let len = style.write(host, budget, value, output)?;
            jillclimb_heap::copy(
                host,
                budget,
                units,
                output.get_mut(len..).ok_or(Fault::Capacity)?,
            )?;
            len
        } else {
            jillclimb_heap::copy(host, budget, units, output)?;
            style.write(
                host,
                budget,
                value,
                output.get_mut(units.len()..).ok_or(Fault::Capacity)?,
            )?
        };
        digits.checked_add(units.len()).ok_or(Fault::Overflow)
    })
}
