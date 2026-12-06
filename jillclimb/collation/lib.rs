//! UTS #10 English collation with the CLDR root order.

#![forbid(unsafe_code)]
#![no_std]

use core::cmp::Ordering;

use collator_style::{CaseFirst, Sensitivity, Settings, Usage};
use normalize::{Form, combining_class};
use policy::Fault;
use utf16::CodePoint;

const NODES: &[[u8; 12]] = include_bytes!("nodes.bin").as_chunks::<12>().0;
const ELEMENTS: &[[u8; 6]] = include_bytes!("elements.bin").as_chunks::<6>().0;
const ROOT: u16 = u16::MAX;

struct Weights<'a> {
    units: &'a [u16],
    pending: Pending<'a>,
    shifted: bool,
}

impl<'a> Weights<'a> {
    const fn new(units: &'a [u16]) -> Self {
        Self {
            units,
            pending: Pending::Elements(&[]),
            shifted: false,
        }
    }

    fn next<E>(
        &mut self,
        settings: Settings,
        level: Level,
        step: &mut impl FnMut() -> Result<(), Fault<E>>,
    ) -> Result<Option<Weight>, Fault<E>> {
        loop {
            step()?;
            match self.pending {
                Pending::Elements([first, rest @ ..]) => {
                    self.pending = Pending::Elements(rest);
                    let [p, q, s, t, tertiary, variable] = *first;
                    let primary = u16::from_le_bytes([p, q]);
                    // Shift variable weights and any following primary
                    // ignorables past the last level used by Intl.Collator.
                    if primary != 0 {
                        self.shifted = settings.ignore_punctuation && variable != 0;
                    }
                    if !self.shifted {
                        let secondary = u16::from_le_bytes([s, t]);
                        let value = level.weight(settings.case_first, primary, secondary, tertiary);
                        if value != 0 {
                            return Ok(Some(Weight(value, None)));
                        }
                    }
                    continue;
                }
                Pending::Trail(primary) => {
                    self.pending = Pending::Elements(&[]);
                    return Ok(Some(Weight(primary, None)));
                }
                Pending::Digits(units) => {
                    if let Some(point) = CodePoint::at(units, 0) {
                        let digit = Node::digit(point).ok_or(Fault::InvalidState)?;
                        self.pending =
                            Pending::Digits(units.get(point.width()..).ok_or(Fault::InvalidState)?);
                        return Ok(Some(Weight(u16::from(digit), None)));
                    }
                }
                Pending::Elements([]) => {}
            }
            let Some(point) = CodePoint::at(self.units, 0) else {
                return Ok(None);
            };
            let node = Node::first(point, settings.usage);
            if settings.numeric && node.is_some_and(|node| node.digit < 10) {
                self.shifted = false;
                return self.number(settings.case_first, level, step).map(Some);
            }
            self.units = self.units.get(point.width()..).ok_or(Fault::InvalidState)?;
            let Some(mut node) = node else {
                let (primary, trail) = implicit(point).ok_or(Fault::Overflow)?;
                if level == Level::Primary {
                    self.pending = Pending::Trail(trail);
                }
                self.shifted = false;
                let value = level.weight(settings.case_first, primary, 0x20, 2);
                return Ok(Some(Weight(value, None)));
            };
            while node.extends {
                let Some(point) = CodePoint::at(self.units, 0) else {
                    break;
                };
                step()?;
                let Some(next) = Node::get(node.id, point) else {
                    break;
                };
                node = next;
                self.units = self.units.get(point.width()..).ok_or(Fault::InvalidState)?;
            }
            let elements = ELEMENTS
                .get(usize::from(node.id)..usize::from(node.end))
                .ok_or(Fault::InvalidState)?;
            self.pending = Pending::Elements(elements);
        }
    }

    fn number<E>(
        &mut self,
        case: CaseFirst,
        level: Level,
        step: &mut impl FnMut() -> Result<(), Fault<E>>,
    ) -> Result<Weight, Fault<E>> {
        let mut start = 0;
        let mut end = 0usize;
        let mut length = 0usize;
        while let Some(point) = CodePoint::at(self.units, end) {
            step()?;
            let Some(digit) = Node::digit(point) else {
                break;
            };
            end = end.checked_add(point.width()).ok_or(Fault::Overflow)?;
            if digit == 0 && length == 0 {
                start = end;
            } else {
                length = length.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        let digits = self.units.get(start..end).ok_or(Fault::InvalidState)?;
        self.units = self.units.get(end..).ok_or(Fault::InvalidState)?;
        if level == Level::Primary {
            self.pending = Pending::Digits(digits);
            // The generator verifies decimal digit primaries start at 0x2278.
            // Unique prefix, then significant length and digits. No integer
            // conversion, run-length cap, or leading-zero tie breaker.
            return Ok(Weight(0x2277, Some(length)));
        }
        Ok(Weight(level.weight(case, 0x2278, 0x20, 2), None))
    }
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct Weight(u16, Option<usize>);

enum Pending<'a> {
    Elements(&'static [[u8; 6]]),
    Trail(u16),
    Digits(&'a [u16]),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Level {
    Primary,
    Secondary,
    Case,
    Tertiary,
}

impl Level {
    fn weight(self, first: CaseFirst, primary: u16, secondary: u16, tertiary: u8) -> u16 {
        // UTS #35, Collation, "Case Parameters" for untailored mappings.
        let upper = matches!(tertiary, 0x08..=0x0c | 0x0e | 0x11 | 0x12 | 0x1d);
        let case = if upper == (first == CaseFirst::Upper) {
            1
        } else {
            3
        };
        match self {
            Self::Primary => primary,
            Self::Secondary => secondary,
            // A continuation of a wide primary has no case of its own.
            Self::Case if primary == 0 || tertiary == 0 => 0,
            Self::Case => u16::from(case),
            Self::Tertiary if tertiary == 0 || first == CaseFirst::False => u16::from(tertiary),
            Self::Tertiary if primary == 0 && secondary == 0 => u16::from_le_bytes([tertiary, 3]),
            Self::Tertiary => u16::from_le_bytes([tertiary, case]),
        }
    }
}

#[derive(Clone, Copy)]
struct Node {
    id: u16,
    end: u16,
    digit: u8,
    extends: bool,
}

impl Node {
    fn first(point: CodePoint, usage: Usage) -> Option<Self> {
        let mut node = Self::get(ROOT, point)?;
        // TODO(anp) extend root search tailoring to Arabic, Korean and symbols.
        // CLDR root search suppresses middle-dot and logical-order contractions.
        if usage == Usage::Search
            && matches!(point.value(),
            0x4c | 0x6c | 0xe40..=0xe44 | 0xec0..=0xec4 |
            0x19b5..=0x19b7 | 0x19ba | 0xaab5 | 0xaab6 | 0xaab9 | 0xaabb | 0xaabc)
        {
            node.extends = false;
        }
        Some(node)
    }

    fn get(parent: u16, point: CodePoint) -> Option<Self> {
        let index = NODES
            .binary_search_by_key(&(parent, point.value()), |&[a, b, c, d, e, f, ..]| {
                (u16::from_le_bytes([a, b]), u32::from_le_bytes([c, d, e, f]))
            })
            .ok()?;
        let &[.., a, b, c, d, digit, children] = NODES.get(index)?;
        Some(Self {
            id: u16::from_le_bytes([a, b]),
            end: u16::from_le_bytes([c, d]),
            digit,
            extends: children != 0,
        })
    }

    fn digit(point: CodePoint) -> Option<u8> {
        let digit = Self::get(ROOT, point)?.digit;
        (digit < 10).then_some(digit)
    }
}

/// Number of temporary UTF-16 units required by `compare`.
pub fn capacity<E>(
    left: &[u16],
    right: &[u16],
    mut step: impl FnMut() -> Result<(), Fault<E>>,
) -> Result<usize, Fault<E>> {
    let a = Form::Nfd.length(left, &mut step).map_err(fault)?;
    let b = Form::Nfd.length(right, step).map_err(fault)?;
    a.checked_add(b).ok_or(Fault::Overflow)
}

/// Normalize both inputs, then compare one level of the sort keys at a time.
/// Scratch is private to this operation and can be discarded on any failure.
pub fn compare<E>(
    settings: Settings,
    left: &[u16],
    right: &[u16],
    scratch: &mut [u16],
    mut step: impl FnMut() -> Result<(), Fault<E>>,
) -> Result<Ordering, Fault<E>> {
    let used = Form::Nfd.write(left, scratch, &mut step).map_err(fault)?;
    let (a, b) = scratch.split_at_mut_checked(used).ok_or(Fault::Capacity)?;
    let used = Form::Nfd.write(right, b, &mut step).map_err(fault)?;
    let b = b.get_mut(..used).ok_or(Fault::Capacity)?;
    contract(a, settings.usage, &mut step)?;
    contract(b, settings.usage, &mut step)?;
    let levels: &[Level] = match settings.sensitivity {
        Sensitivity::Base => &[Level::Primary],
        Sensitivity::Accent => &[Level::Primary, Level::Secondary],
        Sensitivity::Case => &[Level::Primary, Level::Case],
        Sensitivity::Variant => &[Level::Primary, Level::Secondary, Level::Tertiary],
    };
    for &level in levels {
        let mut a = Weights::new(a);
        let mut b = Weights::new(b);
        loop {
            let x = a.next(settings, level, &mut step)?;
            let y = b.next(settings, level, &mut step)?;
            match x.cmp(&y) {
                Ordering::Equal if x.is_none() => break,
                Ordering::Equal => {}
                order @ (Ordering::Less | Ordering::Greater) => return Ok(order),
            }
        }
    }
    Ok(Ordering::Equal)
}

/// UTS #10 S2.1. Bring each discontiguous contraction together in the
/// normalized copy, leaving intervening marks in order. Every proper prefix
/// has a mapping, so subsequent levels need only greedy contiguous lookups.
fn contract<E>(
    mut units: &mut [u16],
    usage: Usage,
    step: &mut impl FnMut() -> Result<(), Fault<E>>,
) -> Result<(), Fault<E>> {
    while let Some(first) = CodePoint::at(units, 0) {
        step()?;
        let mut end = first.width();
        let mut cursor = end;
        let mut blocked = 0;
        let mut node = Node::first(first, usage);
        while let Some(parent) = node.filter(|node| node.extends) {
            let Some(point) = CodePoint::at(units, cursor) else {
                break;
            };
            step()?;
            let class = combining_class(point.value());
            let next = cursor.checked_add(point.width()).ok_or(Fault::Overflow)?;
            if (cursor == end || class > blocked)
                && let Some(child) = Node::get(parent.id, point)
            {
                if cursor > end {
                    // All skipped points have been metered. The range
                    // includes the whole point, so the rotation fits.
                    let span = units.get_mut(end..next).ok_or(Fault::InvalidState)?;
                    span.rotate_right(point.width());
                }
                node = Some(child);
                end = end.checked_add(point.width()).ok_or(Fault::Overflow)?;
            } else if class == 0 {
                break;
            } else {
                blocked = class;
            }
            cursor = next;
        }
        units = units.get_mut(end..).ok_or(Fault::InvalidState)?;
    }
    Ok(())
}

/// UTS #10 table 16. Ranges contain only assigned Unicode 18 siniform
/// characters and unified Han. Other points include lone surrogate units.
fn implicit(point: CodePoint) -> Option<(u16, u16)> {
    let point = point.value();
    let (lead, origin): (u16, u32) = match point {
        0x17000..=0x187ff | 0x18d00..=0x18d20 => (0xfb00, 0x17000),
        0x18800..=0x18aff | 0x18d80..=0x18df2 => (0xfb01, 0x18800),
        0x1b170..=0x1b2fb => (0xfb02, 0x1b170),
        0x18b00..=0x18cda | 0x18cff => (0xfb03, 0x18b00),
        0x18e00..=0x19191 | 0x191a0..=0x191d2 => (0xfb04, 0x18e00),
        0x3d000..=0x3fc3f => (0xfb05, 0x3d000),
        0x4e00..=0x9fff => (0xfb40, 0),
        0x3400..=0x4dbf
        | 0x20000..=0x2a6df
        | 0x2a700..=0x2b81e
        | 0x2b820..=0x2cead
        | 0x2ceb0..=0x2ebe0
        | 0x2ebf0..=0x2ee5d
        | 0x30000..=0x3134a
        | 0x31350..=0x33479 => (0xfb80, 0),
        _ => (0xfbc0, 0),
    };
    let offset = point.checked_sub(origin)?;
    let high = u16::try_from(offset >> 15).ok()?;
    let low = u16::try_from(offset & 0x7fff).ok()?;
    Some((lead.checked_add(high)?, 0x8000 | low))
}

fn fault<E>(error: normalize::Error<Fault<E>>) -> Fault<E> {
    match error {
        normalize::Error::Step(error) => error,
        normalize::Error::Overflow => Fault::Overflow,
        normalize::Error::Capacity => Fault::Capacity,
    }
}
