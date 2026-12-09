//! Format `BigInt` text in checked temporary or realm storage.
#![no_std]

use core::pin::pin;

use jillclimb_bigint::{BigInt, Error};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault, Resource, Stop};
use jillclimb_value::StringId;

// ceil(2^48 / log2(radix)), indexed from radix 2. Round up so a
// synchronous digit conversion cannot exceed its admitted work.
const DIGITS_PER_BIT: [u64; 35] = [
    281_474_976_710_656,
    177_590_937_692_586,
    140_737_488_355_328,
    121_224_674_153_534,
    108_889_384_906_795,
    100_263_409_695_399,
    93_824_992_236_886,
    88_795_468_846_293,
    84_732_411_018_728,
    81_364_515_255_698,
    78_515_459_130_754,
    76_065_278_223_761,
    73_929_271_757_659,
    72_045_779_072_249,
    70_368_744_177_664,
    68_863_005_644_978,
    67_501_208_442_190,
    66_261_718_407_356,
    65_127_177_160_497,
    64_083_477_949_685,
    63_119_025_199_151,
    62_224_189_575_599,
    61_390_900_507_122,
    60_612_337_076_767,
    59_882_690_469_217,
    59_196_979_230_862,
    58_550_904_036_472,
    57_940_732_372_764,
    57_363_206_133_548,
    56_815_466_944_764,
    56_294_995_342_132,
    55_799_560_869_058,
    55_327_180_854_943,
    54_876_086_147_086,
    54_444_692_453_398,
];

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
        budget.charge_fuel(host, 1).await?;
        let capacity = self.capacity(value)?;
        pin!(heap.reserve(host, budget, 1, capacity)).await?;
        pin!(self.create(host, budget, heap, value, capacity)).await
    }

    async fn create<H>(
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
        let work = self.writer_work(value, capacity, 0)?;
        pin!(budget.admit_fuel(host, work))
            .await
            .map_err(Stop::fault)?;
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

    /// The formatter visits each digit of every successive 32-bit
    /// prefix. Their bit lengths form an arithmetic progression ending
    /// at the full magnitude. Bound the sum, including digit rounding,
    /// before entering the synchronous heap writer. The final digit scan
    /// alone covers the spare rounding units. Charge only actual steps.
    fn digit_work<E>(self, value: BigInt<'_>) -> Result<usize, Fault<E>> {
        let n = value.limbs().len();
        let bits = value.bit_length().ok_or(Fault::Overflow)?;
        let mean = bits
            .checked_sub(n.saturating_sub(1).checked_mul(16).ok_or(Fault::Overflow)?)
            .ok_or(Fault::Overflow)?;
        let radix = self.radix().checked_sub(2).ok_or(Fault::InvalidState)?;
        let scale = DIGITS_PER_BIT
            .get(usize::from(radix))
            .ok_or(Fault::InvalidState)?;
        let total = u128::try_from(mean)
            .map_err(|_| Fault::Overflow)?
            .checked_mul(u128::try_from(n).map_err(|_| Fault::Overflow)?)
            .and_then(|bits| bits.checked_mul(u128::from(*scale)))
            .ok_or(Fault::Overflow)?;
        let digits = usize::try_from(total >> 48).map_err(|_| Fault::Overflow)?;
        digits
            .checked_add(n)
            .and_then(|cost| cost.checked_add(1))
            .ok_or(Fault::Overflow)
    }

    /// Include initialization of unpublished UTF-16 units and any copying
    /// that precedes conversion. The heap then charges each actual write.
    fn writer_work<E>(
        self,
        value: BigInt<'_>,
        capacity: usize,
        prefix: usize,
    ) -> Result<usize, Fault<E>> {
        self.digit_work(value)?
            .checked_add(capacity)
            .and_then(|n| n.checked_add(prefix))
            .and_then(|n| n.checked_add(1))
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
/// stage a transient property key inside a heap batch without allocating.
pub async fn format_in<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: BigInt<'_>,
    radix: u8,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let capacity = capacity(value, radix)?;
    pin!(Style::Radix(radix).create(host, budget, heap, value, capacity)).await
}

/// Write a decimal spelling into reserved storage. The returned prefix
/// contains only the initialized sign and digits.
pub async fn decimal<'a, H>(
    host: &H,
    budget: &mut Budget,
    value: BigInt<'_>,
    output: &'a mut [u16],
) -> Result<&'a [u16], Fault<H::Error>>
where
    H: HeapHost,
{
    let work = Style::Radix(10).digit_work(value)?;
    pin!(budget.admit_fuel(host, work))
        .await
        .map_err(Stop::fault)?;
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
    budget.charge_fuel(host, 1).await?;
    let size = capacity(value, 10)?;
    let (storage, mut guard) = pin!(budget.storage(host, size, || host.string_units(size))).await?;
    let mut buffer = storage;
    let units = buffer.as_mut();
    guard.check(host)?;
    if units.len() != size {
        return Err(Fault::Capacity);
    }
    let digits = pin!(decimal(host, &mut guard, value, units)).await?;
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
    budget.charge_fuel(host, 1).await?;
    let style = Style::Radix(10);
    let capacity = style
        .capacity(value)?
        .checked_add(heap.string(other)?.len())
        .ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, budget, 1, capacity)).await?;
    let prefix = if integer_first {
        0
    } else {
        heap.string(other)?.len()
    };
    let work = style.writer_work(value, capacity, prefix)?;
    pin!(budget.admit_fuel(host, work))
        .await
        .map_err(Stop::fault)?;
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
