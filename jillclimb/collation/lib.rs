//! UTS #10 collation with the CLDR root order and locale tailorings.

#![forbid(unsafe_code)]
#![no_std]

use core::cmp::Ordering;

use collator_style::{
    CaseFirst, Collation, Locale, Order, Sensitivity, Settings, Tailoring, Usage,
};
use normalize::{Form, combining_class};
use policy::Fault;
use utf16::CodePoint;

const NODES: &[[u8; 12]] = include_bytes!("nodes.bin").as_chunks::<12>().0;
const ELEMENTS: &[[u8; 6]] = include_bytes!("elements.bin").as_chunks::<6>().0;
const JIS: &[[u8; 4]] = include_bytes!("jis.bin").as_chunks::<4>().0;
const JIS_LEAD: u16 = 0xfb3f;
const ANCHORS: Anchors = {
    let [a, b, c, d, e, f, g, h, common] = *include_bytes!("anchors.bin");
    Anchors {
        numeric: u16::from_le_bytes([a, b]),
        greek: u16::from_le_bytes([c, d]),
        kana: u16::from_le_bytes([e, f]),
        bopomofo: u16::from_le_bytes([g, h]),
        common,
    }
};

struct Anchors {
    numeric: u16,
    greek: u16,
    kana: u16,
    bopomofo: u16,
    common: u8,
}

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
        let reorder = level == Level::Primary && settings.order == Order::sort(Locale::Japanese);
        loop {
            step()?;
            match self.pending {
                Pending::Elements([first, rest @ ..]) => {
                    self.pending = Pending::Elements(rest);
                    let [p, q, s, t, tertiary, flags] = *first;
                    let primary = u16::from_le_bytes([p, q]);
                    // Shift variable weights and any following primary
                    // ignorables past the last level used by Intl.Collator.
                    if primary != 0 {
                        self.shifted = settings.ignore_punctuation && flags & 1 != 0;
                    }
                    if !self.shifted {
                        let secondary = u16::from_le_bytes([s, t]);
                        let value =
                            level.weight(settings.case_first, primary, secondary, tertiary, flags);
                        if value != 0 {
                            // A continuation belongs to the preceding wide primary.
                            return Ok(Some(Weight::new(value, reorder && tertiary != 0)));
                        }
                    }
                    continue;
                }
                Pending::Trail(primary) => {
                    self.pending = Pending::Elements(&[]);
                    return Ok(Some(Weight::new(primary, false)));
                }
                Pending::Digits(units) => {
                    if let Some(point) = CodePoint::at(units, 0) {
                        let digit = Node::digit(point).ok_or(Fault::InvalidState)?;
                        self.pending =
                            Pending::Digits(units.get(point.width()..).ok_or(Fault::InvalidState)?);
                        return Ok(Some(Weight::new(u16::from(digit), false)));
                    }
                }
                Pending::Elements([]) => {}
            }
            let Some(point) = CodePoint::at(self.units, 0) else {
                return Ok(None);
            };
            let node = Node::first(point, settings.order);
            if settings.numeric && node.is_some_and(|node| node.digit < 10) {
                self.shifted = false;
                return self.number(settings.case_first, level, step).map(Some);
            }
            self.units = self.units.get(point.width()..).ok_or(Fault::InvalidState)?;
            let Some(mut node) = node else {
                let (primary, trail) = if reorder && let Some(rank) = jis(point) {
                    (JIS_LEAD, rank)
                } else {
                    implicit(point).ok_or(Fault::Overflow)?
                };
                if level == Level::Primary {
                    self.pending = Pending::Trail(trail);
                }
                self.shifted = false;
                let value = level.weight(settings.case_first, primary, 0x20, ANCHORS.common, 0);
                return Ok(Some(Weight::new(value, reorder)));
            };
            while let Some((next, end)) = node.extend(self.units, 0, step)? {
                node = next;
                self.units = self.units.get(end..).ok_or(Fault::InvalidState)?;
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
            // Numeric runs sort immediately before decimal digit primaries.
            // Unique prefix, then significant length and digits. No integer
            // conversion, run-length cap, or leading-zero tie breaker.
            return Ok(Weight(0, ANCHORS.numeric, Some(length)));
        }
        let value = level.weight(case, ANCHORS.numeric, 0x20, ANCHORS.common, 0);
        Ok(Weight::new(value, false))
    }
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct Weight(u8, u16, Option<usize>);

impl Weight {
    fn new(value: u16, reorder: bool) -> Self {
        // CLDR [reorder Latn Kana Hani] leaves special groups before
        // Latin. Order within each group is inherited from the root.
        let group = if !reorder || value < ANCHORS.greek {
            0
        } else if (ANCHORS.kana..ANCHORS.bopomofo).contains(&value) {
            1
        } else if (JIS_LEAD..0xfbc0).contains(&value) {
            2
        } else {
            3
        };
        Self(group, value, None)
    }
}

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
    fn weight(
        self,
        first: CaseFirst,
        primary: u16,
        secondary: u16,
        tertiary: u8,
        flags: u8,
    ) -> u16 {
        let case = if flags & 4 != 0 {
            2
        } else if (flags & 2 != 0) == (first == CaseFirst::Upper) {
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
    fn first(point: CodePoint, order: Order) -> Option<Self> {
        let search = order.usage() == Usage::Search;
        let selected = match order.usage() {
            Usage::Sort | Usage::Search => match order.locale() {
                Locale::German => search.then_some(Tailoring::PHONEBOOK),
                Locale::Thai => (!search).then_some(Tailoring::THAI),
                Locale::Spanish => Some(Tailoring::SPANISH),
                Locale::Swedish => Some(Tailoring::SWEDISH),
                Locale::Turkish => Some(Tailoring::TURKISH),
                Locale::Japanese => (!search).then_some(Tailoring::JAPANESE),
                Locale::English | Locale::French | Locale::Italian => None,
            },
            Usage::SortBy(ordering) | Usage::Locale(ordering) => Some(match ordering {
                Collation::Emoji => Tailoring::EMOJI,
                Collation::Eor => Tailoring::EOR,
                Collation::Phonebook => Tailoring::PHONEBOOK,
                Collation::Traditional if order.locale() == Locale::Spanish => {
                    Tailoring::TRADITIONAL_SPANISH
                }
                Collation::Traditional => Tailoring::TRADITIONAL_SWEDISH,
            }),
        };
        if let Some(table) = selected
            && let Some(node) = Self::get(table.root(), point)
        {
            return Some(node);
        }
        if search && let Some(node) = Self::get(Tailoring::SEARCH.root(), point) {
            return Some(node);
        }
        Self::get(Tailoring::ROOT.root(), point)
    }

    /// An incomplete prefix consumes nothing until a mapped descendant
    /// matches. This keeps the last complete match on a truncated sequence.
    fn extend<E>(
        mut self,
        units: &[u16],
        mut at: usize,
        step: &mut impl FnMut() -> Result<(), Fault<E>>,
    ) -> Result<Option<(Self, usize)>, Fault<E>> {
        while self.extends {
            let Some(point) = CodePoint::at(units, at) else {
                break;
            };
            step()?;
            let Some(next) = Self::get(self.id, point) else {
                break;
            };
            at = at.checked_add(point.width()).ok_or(Fault::Overflow)?;
            if next.id != next.end {
                return Ok(Some((next, at)));
            }
            self = next;
        }
        Ok(None)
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
        let digit = Self::get(Tailoring::ROOT.root(), point)?.digit;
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
    contract(a, settings.order, &mut step)?;
    contract(b, settings.order, &mut step)?;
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
/// normalized copy, leaving intervening marks in order. Subsequent levels
/// only need to look for contiguous matches.
fn contract<E>(
    mut units: &mut [u16],
    order: Order,
    step: &mut impl FnMut() -> Result<(), Fault<E>>,
) -> Result<(), Fault<E>> {
    while let Some(first) = CodePoint::at(units, 0) {
        step()?;
        let mut end = first.width();
        let mut cursor = end;
        let mut blocked = 0;
        let mut node = Node::first(first, order);
        while let Some(parent) = node.filter(|node| node.extends) {
            let Some(point) = CodePoint::at(units, cursor) else {
                break;
            };
            step()?;
            let class = combining_class(point.value());
            if (cursor == end || class > blocked)
                && let Some((child, after)) = parent.extend(units, cursor, step)?
                // Incomplete context prefixes must match contiguously.
                && (cursor == end || after.checked_sub(cursor) == Some(point.width()))
            {
                let width = after.checked_sub(cursor).ok_or(Fault::InvalidState)?;
                if cursor > end {
                    // All skipped points have been metered. Since end is
                    // before cursor the range includes the entire match.
                    let span = units.get_mut(end..after).ok_or(Fault::InvalidState)?;
                    span.rotate_right(width);
                }
                node = Some(child);
                end = end.checked_add(width).ok_or(Fault::Overflow)?;
                cursor = after;
            } else if class == 0 {
                break;
            } else {
                blocked = class;
                cursor = cursor.checked_add(point.width()).ok_or(Fault::Overflow)?;
            }
        }
        units = units.get_mut(end..).ok_or(Fault::InvalidState)?;
    }
    Ok(())
}

/// Japanese standard inserts the JIS X 0208 list before untailored Han.
fn jis(point: CodePoint) -> Option<u16> {
    let point = u16::try_from(point.value()).ok()?;
    let index = JIS
        .binary_search_by_key(&point, |&[a, b, ..]| u16::from_le_bytes([a, b]))
        .ok()?;
    let &[.., a, b] = JIS.get(index)?;
    Some(u16::from_le_bytes([a, b]))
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
