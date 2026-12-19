//! UAX #15 normalization for ECMAScript strings.

#![no_std]

use core::array;
use core::fmt;
use core::str::Chars;

use jillclimb_language_tag::{Work, synchronous};
use jillclimb_utf16::CodePoint;

// Records contain a little-endian code point and its class, two composition
// operands and their result, or a code point and two spans into SEQUENCES.
const CLASSES: &[[u8; 5]] = include_bytes!("classes.bin").as_chunks::<5>().0;
// Compress sparse UCD class numbers into a dense ascending range. This
// keeps the histogram small enough to retain across a fuel suspension.
const CLASS_BITS: [u64; 4] = [class_mask(0), class_mask(1), class_mask(2), class_mask(3)];
/// Upper bound for the distinct nonzero classes in the pinned UCD.
pub const CLASS_COUNT: usize = 64;
const COMPOSITIONS: &[[[u8; 4]; 3]] = include_bytes!("compositions.bin")
    .as_chunks::<4>()
    .0
    .as_chunks::<3>()
    .0;
const DECOMPOSITIONS: &[[[u8; 4]; 3]] = include_bytes!("decompositions.bin")
    .as_chunks::<4>()
    .0
    .as_chunks::<3>()
    .0;
const SEQUENCES: &str = include_str!("sequences.txt");

// Unicode §3.12, conjoining jamo and precomposed Hangul syllables.
const L_BASE: u32 = 0x1100;
const V_BASE: u32 = 0x1161;
const T_BASE: u32 = 0x11a7;
const S_BASE: u32 = 0xac00;
const L_COUNT: u32 = 19;
const V_COUNT: u32 = 21;
const T_COUNT: u32 = 28;
const N_COUNT: u32 = V_COUNT * T_COUNT;
const S_COUNT: u32 = L_COUNT * N_COUNT;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Form {
    Nfc,
    Nfd,
    Nfkc,
    Nfkd,
}

impl Form {
    /// Recognize exactly the four case-sensitive ECMAScript form names.
    pub const fn parse(name: &[u16]) -> Option<Self> {
        match name {
            [0x4e, 0x46, 0x43] => Some(Self::Nfc),
            [0x4e, 0x46, 0x44] => Some(Self::Nfd),
            [0x4e, 0x46, 0x4b, 0x43] => Some(Self::Nfkc),
            [0x4e, 0x46, 0x4b, 0x44] => Some(Self::Nfkd),
            _ => None,
        }
    }

    /// Count the exact UTF-16 capacity required. Both passes call `step` on
    /// entry and for each visit to a decomposed point, including ordering work.
    pub fn length<E>(
        self,
        input: &[u16],
        mut step: impl FnMut() -> Result<(), E>,
    ) -> Result<usize, Error<E>> {
        synchronous(self.run(input, None, &mut step)).unwrap_or(Err(Error::Capacity))
    }

    /// Write into an unpublished host buffer. Discard partial writes on error.
    pub fn write<E>(
        self,
        input: &[u16],
        output: &mut [u16],
        mut step: impl FnMut() -> Result<(), E>,
    ) -> Result<usize, Error<E>> {
        synchronous(self.run(input, Some(output), &mut step)).unwrap_or(Err(Error::Capacity))
    }

    /// Size or render a normalized spelling, parking between visits.
    pub async fn run<E>(
        self,
        input: &[u16],
        output: Option<&mut [u16]>,
        step: &mut impl Work<Error = E>,
    ) -> Result<usize, Error<E>> {
        step.step().await.map_err(Error::Step)?;
        let mut writer = Writer {
            output,
            length: 0,
            compose: matches!(self, Self::Nfc | Self::Nfkc),
            starter: None,
            previous_class: 0,
        };
        let mut points = char::decode_utf16(input.iter().copied())
            .flat_map(|item| match item {
                Ok(scalar) => self.decompose(u32::from(scalar)),
                Err(error) => Expansion::Single(Some(u32::from(error.unpaired_surrogate()))),
            })
            .map(|point| (point, combining_class(point)))
            .peekable();
        let mut classes = [MarkClass::default(); CLASS_COUNT];
        while let Some(&(point, class)) = points.peek() {
            if class == 0 {
                points.next();
                step.step().await.map_err(Error::Step)?;
                writer.push(point, 0)?;
                continue;
            }
            // Count widths by canonical class. Reserve each class a span
            // in canonical order, then scatter into those spans in source
            // order. A long mixed run needs no per-mark scratch.
            let marks = points.clone().take_while(|&(_, class)| class != 0);
            let mut active = 0u64;
            while let Some(&(point, class)) = points.peek()
                && class != 0
            {
                points.next();
                step.step().await.map_err(Error::Step)?;
                let index = class_index(class);
                let state = classes.get_mut(index).ok_or(Error::Overflow)?;
                let bit = 1u64
                    .checked_shl(u32::try_from(index).map_err(|_| Error::Overflow)?)
                    .ok_or(Error::Overflow)?;
                if active & bit == 0 {
                    *state = MarkClass {
                        first: point,
                        ..MarkClass::default()
                    };
                    active |= bit;
                }
                let width = CodePoint::new(point).ok_or(Error::Overflow)?.width();
                state.offset = state.offset.checked_add(width).ok_or(Error::Overflow)?;
            }
            while active != 0 {
                step.step().await.map_err(Error::Step)?;
                let index =
                    usize::try_from(active.trailing_zeros()).map_err(|_| Error::Overflow)?;
                active &= active.wrapping_sub(1);
                let state = classes.get_mut(index).ok_or(Error::Overflow)?;
                let class = combining_class(state.first);
                let mut retained = state.offset;
                if writer.try_compose(state.first, class)? {
                    let width = CodePoint::new(state.first).ok_or(Error::Overflow)?.width();
                    retained = retained.checked_sub(width).ok_or(Error::Overflow)?;
                    state.skip = 1;
                    if retained != 0 {
                        // The first retained mark blocks this entire class.
                        // Only successful compositions cause a replay. Their
                        // number is bounded by the decomposition of a single
                        // Unicode scalar, regardless of the length of the run.
                        let mut first = true;
                        for (next, candidate) in marks.clone() {
                            step.step().await.map_err(Error::Step)?;
                            if candidate != class || core::mem::take(&mut first) {
                                continue;
                            }
                            if !writer.try_compose(next, class)? {
                                break;
                            }
                            let width = CodePoint::new(next).ok_or(Error::Overflow)?.width();
                            retained = retained.checked_sub(width).ok_or(Error::Overflow)?;
                            state.skip = state.skip.checked_add(1).ok_or(Error::Overflow)?;
                        }
                    }
                }
                state.offset = writer.length;
                writer.length = writer.length.checked_add(retained).ok_or(Error::Overflow)?;
                if retained != 0 {
                    writer.previous_class = class;
                }
            }
            for (point, class) in marks {
                step.step().await.map_err(Error::Step)?;
                let state = classes.get_mut(class_index(class)).ok_or(Error::Overflow)?;
                if state.skip == 0 {
                    state.offset = writer.put(state.offset, point)?;
                } else {
                    state.skip = state.skip.checked_sub(1).ok_or(Error::Overflow)?;
                }
            }
        }
        Ok(writer.length)
    }

    fn decompose(self, point: u32) -> Expansion {
        if let Some(jamo) = hangul_decomposition(point) {
            return Expansion::Hangul(jamo.into_iter());
        }
        if let Some(mapping) = self.mapping(point) {
            return Expansion::Mapped(mapping.chars());
        }
        Expansion::Single(Some(point))
    }

    fn mapping(self, point: u32) -> Option<&'static str> {
        let index = DECOMPOSITIONS
            .binary_search_by_key(&point, |&[key, ..]| u32::from_le_bytes(key))
            .ok()?;
        let &[_, canonical, compatibility] = DECOMPOSITIONS.get(index)?;
        let [start_low, start_high, end_low, end_high] = match self {
            Self::Nfc | Self::Nfd => canonical,
            Self::Nfkc | Self::Nfkd => compatibility,
        };
        let start = usize::from(u16::from_le_bytes([start_low, start_high]));
        let end = usize::from(u16::from_le_bytes([end_low, end_high]));
        if start == end {
            return None;
        }
        SEQUENCES.get(start..end)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error<E> {
    Overflow,
    Capacity,
    Step(E),
}

impl<E> fmt::Display for Error<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Overflow => f.write_str("normalization exceeded representation bounds"),
            Self::Capacity => f.write_str("normalization buffer is too small"),
            Self::Step(_) => f.write_str("normalization interrupted"),
        }
    }
}

impl<E: core::error::Error + 'static> core::error::Error for Error<E> {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Step(error) => Some(error),
            Self::Capacity | Self::Overflow => None,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct MarkClass {
    offset: usize,
    first: u32,
    skip: u32,
}

struct Writer<'a> {
    output: Option<&'a mut [u16]>,
    length: usize,
    compose: bool,
    starter: Option<(usize, u32)>,
    previous_class: u8,
}

impl Writer<'_> {
    fn try_compose<E>(&mut self, point: u32, class: u8) -> Result<bool, Error<E>> {
        // D115-D117: only retained characters can block composition.
        if let Some((index, starter)) = self.starter
            && (self.previous_class == 0 || self.previous_class < class)
            && let Some(composite) = compose(starter, point)
        {
            // The generator verifies that composition preserves the
            // starter's UTF-16 width. Hangul starters always occupy one unit.
            self.put(index, composite)?;
            self.starter = Some((index, composite));
            return Ok(true);
        }
        Ok(false)
    }

    fn push<E>(&mut self, point: u32, class: u8) -> Result<(), Error<E>> {
        if self.compose {
            if self.try_compose(point, class)? {
                return Ok(());
            }
            if class == 0 {
                self.starter = Some((self.length, point));
            }
            self.previous_class = class;
        }
        self.length = self.put(self.length, point)?;
        Ok(())
    }

    fn put<E>(&mut self, index: usize, point: u32) -> Result<usize, Error<E>> {
        let point = CodePoint::new(point).ok_or(Error::Overflow)?;
        let mut units = [0; 2];
        let encoded = point.encode(&mut units);
        let end = index.checked_add(encoded.len()).ok_or(Error::Overflow)?;
        if let Some(output) = &mut self.output {
            let destination = output.get_mut(index..end).ok_or(Error::Capacity)?;
            destination.copy_from_slice(encoded);
        }
        Ok(end)
    }
}

#[derive(Clone)]
enum Expansion {
    Single(Option<u32>),
    Mapped(Chars<'static>),
    Hangul(array::IntoIter<u32, 3>),
}

impl Iterator for Expansion {
    type Item = u32;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Single(value) => value.take(),
            Self::Mapped(sequence) => sequence.next().map(u32::from),
            Self::Hangul(jamo) => jamo.next().filter(|&point| point != T_BASE),
        }
    }
}

const fn class_mask(group: u8) -> u64 {
    let mut mask = 0;
    let mut rest = CLASSES;
    while let [[.., class], tail @ ..] = rest {
        if *class >> 6 == group {
            mask |= 1u64.wrapping_shl(u32::from_le_bytes([*class, 0, 0, 0]));
        }
        rest = tail;
    }
    mask
}

fn class_index(class: u8) -> usize {
    let group = usize::from(class >> 6);
    let below = 1u64.wrapping_shl(u32::from(class)).wrapping_sub(1);
    let mut rank = 0u32;
    for (i, mask) in CLASS_BITS.into_iter().enumerate() {
        if i == group {
            rank = rank.saturating_add((mask & below).count_ones());
            break;
        }
        rank = rank.saturating_add(mask.count_ones());
    }
    usize::try_from(rank).unwrap_or(CLASS_COUNT)
}

/// Canonical combining class, also needed for UTS #10 discontiguous matches.
pub fn combining_class(point: u32) -> u8 {
    let index = CLASSES.binary_search_by_key(&point, |&[low, mid, high, top, _]| {
        u32::from_le_bytes([low, mid, high, top])
    });
    if let Ok(index) = index
        && let Some(&[.., class]) = CLASSES.get(index)
    {
        return class;
    }
    0
}

fn hangul_decomposition(point: u32) -> Option<[u32; 3]> {
    let index = point.checked_sub(S_BASE)?;
    if index >= S_COUNT {
        return None;
    }
    Some([
        L_BASE.checked_add(index.checked_div(N_COUNT)?)?,
        V_BASE.checked_add(index.checked_rem(N_COUNT)?.checked_div(T_COUNT)?)?,
        T_BASE.checked_add(index.checked_rem(T_COUNT)?)?,
    ])
}

fn compose(first: u32, second: u32) -> Option<u32> {
    if (L_BASE..L_BASE + L_COUNT).contains(&first) && (V_BASE..V_BASE + V_COUNT).contains(&second) {
        let leading = first.checked_sub(L_BASE)?.checked_mul(N_COUNT)?;
        let vowel = second.checked_sub(V_BASE)?.checked_mul(T_COUNT)?;
        return S_BASE.checked_add(leading)?.checked_add(vowel);
    }
    if (S_BASE..S_BASE + S_COUNT).contains(&first)
        && (T_BASE + 1..T_BASE + T_COUNT).contains(&second)
        && first.checked_sub(S_BASE)?.is_multiple_of(T_COUNT)
    {
        return first.checked_add(second.checked_sub(T_BASE)?);
    }
    let index = COMPOSITIONS
        .binary_search_by_key(&(first, second), |&[left, right, _]| {
            (u32::from_le_bytes(left), u32::from_le_bytes(right))
        })
        .ok()?;
    let &[_, _, result] = COMPOSITIONS.get(index)?;
    Some(u32::from_le_bytes(result))
}
