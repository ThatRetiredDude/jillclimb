//! UTS #10 default collation, CLDR root order and locale tailorings.

#![no_std]

/// The discontiguous contraction scan only moves its cursors. It and
/// the identical tie breaker share immutable NFD text, never raw input.
#[expect(
    clippy::inline_modules,
    reason = "enforce privacy in a single-source crate"
)]
mod preparation {
    use super::{Fault, Form, Work, fault, pin};

    #[derive(Clone, Copy)]
    pub struct Nfd<'a>(&'a [u16]);

    impl<'a> Nfd<'a> {
        pub(super) async fn write<E>(
            source: &[u16],
            scratch: &'a mut [u16],
            step: &mut impl Work<Error = Fault<E>>,
        ) -> Result<(Self, &'a mut [u16]), Fault<E>> {
            let used = pin!(Form::Nfd.run(source, Some(scratch), step))
                .await
                .map_err(fault)?;
            let (units, spare) = scratch.split_at_mut_checked(used).ok_or(Fault::Capacity)?;
            Ok((Self(units), spare))
        }

        pub(super) const fn units(self) -> &'a [u16] {
            self.0
        }
    }
}

use core::cmp::Ordering;
use core::convert::Infallible;
use core::pin::pin;

use jillclimb_collator_style::{CaseFirst, Order, Sensitivity, Settings, Tailoring, Usage};
use jillclimb_language_tag::{Immediate, Work, synchronous};
use jillclimb_normalize::{CLASS_COUNT, Form, combining_class};
use jillclimb_policy::{Budget, Fault, Host, Resource, Stop, live};
use jillclimb_utf16::CodePoint;
use jillclimb_wide_primary::{HAN, Wide};

use preparation::Nfd;

const NODES: &[[u8; 12]] = include_bytes!("nodes.bin").as_chunks::<12>().0;
const ELEMENTS: &[[u8; 6]] = include_bytes!("elements.bin").as_chunks::<6>().0;
const JIS: &[[u8; 4]] = include_bytes!("jis.bin").as_chunks::<4>().0;
const HANJA: &[[u8; 6]] = include_bytes!("hanja.bin").as_chunks::<6>().0;
const PINYIN: &[[u8; 6]] = include_bytes!("pinyin.bin").as_chunks::<6>().0;
const STROKE: &[[u8; 6]] = include_bytes!("stroke.bin").as_chunks::<6>().0;
const ZHUYIN: &[[u8; 6]] = include_bytes!("zhuyin.bin").as_chunks::<6>().0;
const UNIHAN: &[[u8; 6]] = include_bytes!("unihan.bin").as_chunks::<6>().0;
const ANCHORS: Anchors = include!("anchors.in");

/// Unicode 17 Default Unicode Collation Element Table at identical strength.
/// This order is independent of locale selection and `Intl.Collator`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ducet {
    NonIgnorable,
    Shifted,
}

impl Ducet {
    /// Measure the required scratch space in UTF-16 units. Charge the
    /// scan to fuel and check memory admission without reserving storage.
    pub fn capacity<H>(
        host: &H,
        budget: &mut Budget,
        left: &[u16],
        right: &[u16],
    ) -> Result<usize, Fault<H::Error>>
    where
        H: Host,
    {
        capacity(left, right, || {
            budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)
        })
        .and_then(|size| {
            budget.poll(host).map_err(Stop::fault)?;
            budget.growth::<u16, _>(0, size, usize::MAX)
        })
        .map_err(Fault::widen)
    }

    /// Compare UTF-16 strings, including lone surrogates. Supply private
    /// scratch of exactly the measured size. Its contents are unspecified
    /// on return. The comparison charges fuel and reserves scratch bytes
    /// against the current memory budget for the duration of this call.
    pub fn compare<H>(
        self,
        host: &H,
        budget: &mut Budget,
        left: &[u16],
        right: &[u16],
        scratch: &mut [u16],
    ) -> Result<Ordering, Fault<H::Error>>
    where
        H: Host,
    {
        let mut guard = budget.reserve(host, live::MemoryBytes, size_of_val(scratch))?;
        // A synchronous scan cannot produce a host error. Widen once,
        // after all per-unit and final cancellation checks have returned.
        synchronous(Profile::Ducet(self).compare(
            left,
            right,
            scratch,
            &mut Immediate(|| guard.spend(host, Resource::Fuel, 1).map_err(Stop::fault)),
        ))
        .unwrap_or(Err(Fault::InvalidState))
        .and_then(|order| {
            guard.poll(host).map_err(Stop::fault)?;
            Ok(order)
        })
        .map_err(Fault::widen)
    }
}

type ScanFault = Fault<Infallible>;

enum Profile {
    Cldr(Settings),
    Ducet(Ducet),
}

impl Profile {
    async fn compare<E>(
        self,
        left: &[u16],
        right: &[u16],
        scratch: &mut [u16],
        step: &mut impl Work<Error = Fault<E>>,
    ) -> Result<Ordering, Fault<E>> {
        let (a, rest) = pin!(Nfd::write(left, scratch, step)).await?;
        let (b, spare) = pin!(Nfd::write(right, rest, step)).await?;
        // Store the weight cursors in a separate phase so their scratch space
        // can overlap the normalizer in every interpreter future.
        pin!(self.normalized(a, b, spare, step)).await
    }

    async fn normalized<E>(
        self,
        a: Nfd<'_>,
        b: Nfd<'_>,
        spare: &[u16],
        step: &mut impl Work<Error = Fault<E>>,
    ) -> Result<Ordering, Fault<E>> {
        let (settings, variable_mask, fallback) = match self {
            Self::Cldr(settings) => (
                settings,
                u8::from(settings.ignore_punctuation),
                Ordering::Equal,
            ),
            Self::Ducet(mode) => {
                if !spare.is_empty() {
                    return Err(Fault::Capacity);
                }
                // S3.10 uses the original NFD sequence.
                let fallback = pin!(identical(a, b, step)).await?;
                let mask = match mode {
                    Ducet::NonIgnorable => 0,
                    Ducet::Shifted => 8,
                };
                (Settings::default(), mask, fallback)
            }
        };
        let tables = match self {
            Self::Cldr(settings) => Tables::new(settings.order),
            Self::Ducet(_) => Tables::ROOT,
        };
        let levels: &[Level] = match settings.sensitivity {
            Sensitivity::Base => &[Level::Primary],
            Sensitivity::Accent => &[Level::Primary, Level::Secondary],
            Sensitivity::Case => &[Level::Primary, Level::Case],
            Sensitivity::Variant if matches!(self, Self::Ducet(Ducet::Shifted)) => &[
                Level::Primary,
                Level::Secondary,
                Level::Tertiary,
                Level::Quaternary,
            ],
            Sensitivity::Variant => &[Level::Primary, Level::Secondary, Level::Tertiary],
        };
        for &level in levels {
            let mut a = Weights::new(a, tables, variable_mask);
            let mut b = Weights::new(b, tables, variable_mask);
            loop {
                let x = pin!(a.next(settings, level, step)).await?;
                let y = pin!(b.next(settings, level, step)).await?;
                match x.cmp(&y) {
                    Ordering::Equal if x.is_none() => break,
                    Ordering::Equal => {}
                    order @ (Ordering::Less | Ordering::Greater) => return Ok(order),
                }
            }
        }
        Ok(fallback)
    }
}

struct Anchors {
    numeric: u16,
    greek: u16,
    hangul: u16,
    kana: u16,
    bopomofo: u16,
    yi: u16,
    latin: u16,
    devanagari: u16,
    sinhala: u16,
    meetei: u16,
    arabic: u16,
    syriac: u16,
    thai: u16,
    lao: u16,
    secondary: u16,
    tertiary: u8,
}

/// Local mappings take precedence over an import and the root. Several
/// locales share Unihan primaries while retaining different script orders.
#[derive(Clone, Copy)]
struct Tables {
    local: Option<Tailoring>,
    imported: Option<Tailoring>,
    scripts: Option<Tailoring>,
    base: Option<Tailoring>,
}

impl Tables {
    const ROOT: Self = Self {
        local: None,
        imported: None,
        scripts: None,
        base: None,
    };

    fn new(order: Order) -> Self {
        let local = order.tailoring();
        let (imported, scripts) = match local {
            Some(Tailoring::UNIHAN) => {
                let standard = Order::sort(order.locale()).tailoring();
                match standard {
                    Some(Tailoring::PINYIN | Tailoring::STROKE) => {
                        (Some(Tailoring::CHINESE_TONES), Some(Tailoring::STROKE))
                    }
                    Some(Tailoring::JAPANESE) => (standard, standard),
                    _ => (None, standard),
                }
            }
            Some(Tailoring::PINYIN | Tailoring::STROKE | Tailoring::ZHUYIN) => {
                (Some(Tailoring::CHINESE_TONES), local)
            }
            _ => (
                (order.usage() == Usage::Search).then_some(Tailoring::SEARCH),
                local,
            ),
        };
        Self {
            local,
            imported,
            scripts,
            base: Some(Tailoring::CLDR),
        }
    }

    fn first(self, point: CodePoint) -> Option<Node> {
        for table in [self.local, self.imported, self.base].into_iter().flatten() {
            if let Some(node) = Node::get(table.root(), point) {
                return Some(node);
            }
        }
        Node::get(Tailoring::ROOT.root(), point)
    }
}

/// UTS #10 S2.1 operates on NFD. Each nonzero class occupies one
/// contiguous run, and only its first remaining point is unblocked.
/// Keep those runs as slices instead of rotating matched points across
/// all the skipped marks. The ordinary contiguous path needs no scan.
struct Input<'a> {
    tail: &'a [u16],
    marks: [&'a [u16]; CLASS_COUNT],
    count: usize,
}

impl<'a> Input<'a> {
    const fn new(tail: &'a [u16]) -> Self {
        Self {
            tail,
            marks: [&[]; CLASS_COUNT],
            count: 0,
        }
    }

    fn spans(&self) -> impl Iterator<Item = &'a [u16]> {
        self.marks
            .iter()
            .copied()
            .take(self.count)
            .chain([self.tail])
    }

    fn first(&self) -> Option<CodePoint> {
        self.spans().find_map(|span| CodePoint::at(span, 0))
    }

    fn consume<E>(&mut self, mut width: usize) -> Result<(), Fault<E>> {
        for span in self
            .marks
            .iter_mut()
            .take(self.count)
            .chain([&mut self.tail])
        {
            let used = width.min(span.len());
            *span = span.get(used..).ok_or(Fault::InvalidState)?;
            width = width.checked_sub(used).ok_or(Fault::Overflow)?;
            if width == 0 {
                break;
            }
        }
        if width != 0 {
            return Err(Fault::InvalidState);
        }
        if self
            .marks
            .iter()
            .take(self.count)
            .all(|span| span.is_empty())
        {
            self.count = 0;
        }
        Ok(())
    }

    /// An unmapped prefix consumes nothing until a descendant matches.
    /// Lookahead is bounded by the depth of the generated trie.
    fn contiguous<E>(
        &self,
        mut node: Node,
        step: &mut impl Work<Error = Fault<E>>,
    ) -> Result<Option<(Node, usize)>, Fault<E>> {
        let mut width = 0usize;
        for mut span in self.spans() {
            while let Some(point) = CodePoint::at(span, 0) {
                step.tick()?;
                let Some(child) = Node::get(node.id, point) else {
                    return Ok(None);
                };
                width = width.checked_add(point.width()).ok_or(Fault::Overflow)?;
                if child.id != child.end {
                    return Ok(Some((child, width)));
                }
                if !child.extends {
                    return Ok(None);
                }
                node = child;
                span = span.get(point.width()..).ok_or(Fault::InvalidState)?;
            }
        }
        Ok(None)
    }

    async fn index_marks<E>(
        &mut self,
        step: &mut impl Work<Error = Fault<E>>,
    ) -> Result<(), Fault<E>> {
        while let Some(first) = CodePoint::at(self.tail, 0) {
            let class = combining_class(first);
            if class == 0 {
                break;
            }
            let mut end = 0usize;
            while let Some(point) = CodePoint::at(self.tail, end) {
                step.step().await?;
                if combining_class(point) != class {
                    break;
                }
                end = end.checked_add(point.width()).ok_or(Fault::Overflow)?;
            }
            let (group, tail) = self.tail.split_at_checked(end).ok_or(Fault::InvalidState)?;
            *self.marks.get_mut(self.count).ok_or(Fault::Capacity)? = group;
            self.count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
            self.tail = tail;
        }
        Ok(())
    }

    async fn contract<E>(
        &mut self,
        mut node: Node,
        step: &mut impl Work<Error = Fault<E>>,
    ) -> Result<Node, Fault<E>> {
        while node.extends {
            if let Some((child, width)) = self.contiguous(node, step)? {
                self.consume(width)?;
                node = child;
                continue;
            }
            if self.count == 0 {
                pin!(self.index_marks(step)).await?;
            }
            let mut groups = self
                .marks
                .iter_mut()
                .take(self.count)
                .filter(|group| !group.is_empty());
            // The failed contiguous match blocks its entire class.
            groups.next();
            for group in groups {
                while let Some(point) = CodePoint::at(group, 0) {
                    step.step().await?;
                    let Some(child) =
                        Node::get(node.id, point).filter(|child| child.id != child.end)
                    else {
                        break;
                    };
                    *group = group.get(point.width()..).ok_or(Fault::InvalidState)?;
                    node = child;
                    if !node.extends {
                        return Ok(node);
                    }
                }
            }
            break;
        }
        Ok(node)
    }
}

struct Weights<'a> {
    tables: Tables,
    input: Input<'a>,
    pending: Pending<'a>,
    previous: Option<u16>,
    variable_mask: u8,
    shifted: bool,
}

impl<'a> Weights<'a> {
    const fn new(units: Nfd<'a>, tables: Tables, variable_mask: u8) -> Self {
        Self {
            tables,
            input: Input::new(units.units()),
            pending: Pending::Elements(&[], 0),
            previous: None,
            variable_mask,
            shifted: false,
        }
    }

    async fn next<E>(
        &mut self,
        settings: Settings,
        level: Level,
        step: &mut impl Work<Error = Fault<E>>,
    ) -> Result<Option<Weight>, Fault<E>> {
        let tables = self.tables;
        let reorder = if level == Level::Primary {
            tables.scripts
        } else {
            None
        };
        loop {
            step.step().await?;
            match self.pending {
                Pending::Elements([first, rest @ ..], after) => {
                    self.pending = Pending::Elements(rest, after);
                    let [p, q, s, t, tertiary, flags] = *first;
                    let primary = u16::from_le_bytes([p, q]);
                    // UTS #10 table 11. Variables retain their primary
                    // weight only at level four. Following primary
                    // ignorables vanish, even at level four.
                    if primary != 0 {
                        self.shifted = flags & self.variable_mask != 0;
                    }
                    let value = if self.shifted {
                        if level == Level::Quaternary {
                            primary
                        } else {
                            0
                        }
                    } else {
                        let secondary = u16::from_le_bytes([s, t]);
                        level.weight(settings.case_first, primary, secondary, tertiary, flags)
                    };
                    if value != 0 {
                        if level == Level::Secondary && rest.is_empty() && after != 0 {
                            return Ok(Some(Weight(0, value, Some(usize::from(after)))));
                        }
                        // A continuation belongs to the preceding wide primary.
                        let group = if tertiary == 0 { None } else { reorder };
                        return Ok(Some(Weight::new(value, group)));
                    }
                    continue;
                }
                Pending::Trail(primary) => {
                    self.pending = Pending::Elements(&[], 0);
                    return Ok(Some(Weight::new(primary, None)));
                }
                Pending::Digits(units) => {
                    if let Some(point) = CodePoint::at(units, 0) {
                        let digit = Node::digit(point).ok_or(Fault::InvalidState)?;
                        self.pending =
                            Pending::Digits(units.get(point.width()..).ok_or(Fault::InvalidState)?);
                        return Ok(Some(Weight::new(u16::from(digit), None)));
                    }
                }
                Pending::Elements([], _) => {}
            }
            let Some(point) = self.input.first() else {
                return Ok(None);
            };
            let previous = self.previous.take();
            let node = tables.first(point);
            if settings.numeric && node.is_some_and(|node| node.digit < 10) {
                self.shifted = false;
                return pin!(self.number(settings.case_first, level, step))
                    .await
                    .map(Some);
            }
            self.input.consume(point.width())?;
            let Some(mut node) = node else {
                if tables.local == Some(Tailoring::KOREAN)
                    && let Some(expansion) = Pending::hanja(point)
                {
                    self.pending = expansion;
                    continue;
                }
                let tailored = if level == Level::Primary {
                    ideograph(tables.local, point)
                } else {
                    None
                };
                let (primary, trail) = tailored
                    .or_else(|| Wide::implicit(point.value()))
                    .ok_or(Fault::Overflow)?
                    .split();
                if level == Level::Primary {
                    self.pending = Pending::Trail(trail);
                } else if level == Level::Quaternary {
                    // Both elements of the implicit pair are non-variable.
                    self.pending = Pending::Trail(u16::MAX);
                }
                self.shifted = false;
                let value = level.weight(
                    settings.case_first,
                    primary,
                    ANCHORS.secondary,
                    ANCHORS.tertiary,
                    0,
                );
                return Ok(Some(Weight::new(value, reorder)));
            };
            if node.repeats {
                // A repeated-prefix mapping tests the preceding character,
                // even if it matched the same rule. No other contraction
                // contains these starters, as checked by the builder.
                self.previous = Some(node.id);
                if previous == self.previous {
                    step.step().await?;
                    node = Node::get(node.id, point).ok_or(Fault::InvalidState)?;
                }
            }
            if node.extends {
                node = pin!(self.input.contract(node, step)).await?;
            }
            let elements = ELEMENTS
                .get(usize::from(node.id)..usize::from(node.end))
                .ok_or(Fault::InvalidState)?;
            self.pending = Pending::Elements(elements, 0);
        }
    }

    async fn number<E>(
        &mut self,
        case: CaseFirst,
        level: Level,
        step: &mut impl Work<Error = Fault<E>>,
    ) -> Result<Weight, Fault<E>> {
        let mut start = 0;
        let mut end = 0usize;
        let mut length = 0usize;
        while let Some(point) = CodePoint::at(self.input.tail, end) {
            step.step().await?;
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
        let digits = self.input.tail.get(start..end).ok_or(Fault::InvalidState)?;
        self.input.tail = self.input.tail.get(end..).ok_or(Fault::InvalidState)?;
        if level == Level::Primary {
            self.pending = Pending::Digits(digits);
            // Numeric runs sort immediately before decimal digit primaries.
            // Unique prefix, then significant length and digits. No integer
            // conversion, run-length cap, or leading-zero tie breaker.
            return Ok(Weight(0, ANCHORS.numeric, Some(length)));
        }
        let value = level.weight(
            case,
            ANCHORS.numeric,
            ANCHORS.secondary,
            ANCHORS.tertiary,
            0,
        );
        Ok(Weight::new(value, None))
    }
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct Weight(u8, u16, Option<usize>);

impl Weight {
    fn new(value: u16, reorder: Option<Tailoring>) -> Self {
        // Only complete primary weights change script group. Preserve the
        // special groups and the relative order inside each selected range.
        let (before, first, second) = match reorder {
            Some(Tailoring::JAPANESE) => (ANCHORS.greek, ANCHORS.kana..ANCHORS.bopomofo, HAN),
            Some(Tailoring::SINHALA | Tailoring::DICTIONARY) => (
                ANCHORS.latin,
                ANCHORS.sinhala..ANCHORS.meetei,
                ANCHORS.devanagari..ANCHORS.sinhala,
            ),
            Some(Tailoring::ARABIC | Tailoring::COMPAT) => {
                (ANCHORS.latin, ANCHORS.arabic..ANCHORS.syriac, 0..0)
            }
            Some(Tailoring::THAI) => (ANCHORS.latin, ANCHORS.thai..ANCHORS.lao, 0..0),
            Some(Tailoring::KOREAN) => (ANCHORS.latin, ANCHORS.hangul..ANCHORS.kana, HAN),
            Some(Tailoring::PINYIN) => (ANCHORS.latin, HAN, 0..0),
            Some(Tailoring::STROKE | Tailoring::ZHUYIN) => {
                (ANCHORS.latin, HAN, ANCHORS.bopomofo..ANCHORS.yi)
            }
            _ => return Self(0, value, None),
        };
        let group = if value < before {
            0
        } else if first.contains(&value) {
            1
        } else if second.contains(&value) {
            2
        } else {
            3
        };
        Self(group, value, None)
    }
}

enum Pending<'a> {
    Elements(&'static [[u8; 6]], u8),
    Trail(u16),
    Digits(&'a [u16]),
}

impl Pending<'_> {
    /// Share one Hangul expansion for each reading. Its Hanja follow
    /// the reading in CLDR order at the final secondary weight only.
    fn hanja(point: CodePoint) -> Option<Self> {
        let point = u16::try_from(point.value()).ok()?;
        let index = HANJA
            .binary_search_by_key(&point, |&[a, b, ..]| u16::from_le_bytes([a, b]))
            .ok()?;
        let &[_, _, a, b, len, after] = HANJA.get(index)?;
        let start = usize::from(u16::from_le_bytes([a, b]));
        let elements = ELEMENTS.get(start..)?.get(..usize::from(len))?;
        Some(Self::Elements(elements, after))
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Level {
    Primary,
    Secondary,
    Case,
    Tertiary,
    Quaternary,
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
            Self::Quaternary if primary == 0 && secondary == 0 && tertiary == 0 => 0,
            Self::Quaternary => u16::MAX,
        }
    }
}

#[derive(Clone, Copy)]
struct Node {
    id: u16,
    end: u16,
    digit: u8,
    extends: bool,
    repeats: bool,
}

impl Node {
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
            extends: children == 1,
            repeats: children == 2,
        })
    }

    fn digit(point: CodePoint) -> Option<u8> {
        let digit = Self::get(Tailoring::ROOT.root(), point)?.digit;
        (digit < 10).then_some(digit)
    }
}

/// Number of temporary UTF-16 units required by `compare`.
pub fn capacity(
    left: &[u16],
    right: &[u16],
    step: impl FnMut() -> Result<(), ScanFault>,
) -> Result<usize, ScanFault> {
    synchronous(capacity_with(left, right, &mut Immediate(step)))
        .unwrap_or(Err(Fault::InvalidState))
}

/// Measure normalized input with a suspending work meter.
pub async fn capacity_with<E>(
    left: &[u16],
    right: &[u16],
    step: &mut impl Work<Error = Fault<E>>,
) -> Result<usize, Fault<E>> {
    let a = pin!(Form::Nfd.run(left, None, step)).await.map_err(fault)?;
    let b = pin!(Form::Nfd.run(right, None, step))
        .await
        .map_err(fault)?;
    a.checked_add(b).ok_or(Fault::Overflow)
}

/// Normalize both inputs, then compare one level of the sort keys at a time.
/// Scratch is private to this operation and can be discarded on any failure.
pub fn compare(
    settings: Settings,
    left: &[u16],
    right: &[u16],
    scratch: &mut [u16],
    step: impl FnMut() -> Result<(), ScanFault>,
) -> Result<Ordering, ScanFault> {
    synchronous(compare_with(
        settings,
        left,
        right,
        scratch,
        &mut Immediate(step),
    ))
    .unwrap_or(Err(Fault::InvalidState))
}

/// Normalize and consume weights with a suspending work meter.
pub async fn compare_with<E>(
    settings: Settings,
    left: &[u16],
    right: &[u16],
    scratch: &mut [u16],
    step: &mut impl Work<Error = Fault<E>>,
) -> Result<Ordering, Fault<E>> {
    pin!(Profile::Cldr(settings).compare(left, right, scratch, step)).await
}

/// UTS #10 S3.10 and §10.1.5. Compare code points, giving the sort
/// key separator U+FFFE a unique weight below even U+0000.
async fn identical<E>(
    left: Nfd<'_>,
    right: Nfd<'_>,
    step: &mut impl Work<Error = Fault<E>>,
) -> Result<Ordering, Fault<E>> {
    let left = left.units();
    let right = right.units();
    let weight = |point: CodePoint| (point.value() != 0xfffe, point.value());
    let mut at = 0;
    loop {
        step.step().await?;
        let a = CodePoint::at(left, at);
        let b = CodePoint::at(right, at);
        if a != b {
            return Ok(a.map(weight).cmp(&b.map(weight)));
        }
        let Some(point) = a else {
            return Ok(Ordering::Equal);
        };
        at = at.checked_add(point.width()).ok_or(Fault::Overflow)?;
    }
}

fn ideograph(order: Option<Tailoring>, point: CodePoint) -> Option<Wide> {
    let entries = match order? {
        Tailoring::JAPANESE => return jis(point).map(Wide::jis),
        Tailoring::PINYIN => PINYIN,
        Tailoring::STROKE => STROKE,
        Tailoring::ZHUYIN => ZHUYIN,
        Tailoring::UNIHAN => UNIHAN,
        _ => return None,
    };
    let index = entries
        .binary_search_by_key(&point.value(), |&[a, b, c, ..]| {
            u32::from_le_bytes([a, b, c, 0])
        })
        .ok()?;
    let &[.., a, b, c] = entries.get(index)?;
    Wide::ideograph(u32::from_le_bytes([a, b, c, 0]))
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

fn fault<E>(error: jillclimb_normalize::Error<Fault<E>>) -> Fault<E> {
    match error {
        jillclimb_normalize::Error::Step(error) => error,
        jillclimb_normalize::Error::Overflow => Fault::Overflow,
        jillclimb_normalize::Error::Capacity => Fault::Capacity,
    }
}
