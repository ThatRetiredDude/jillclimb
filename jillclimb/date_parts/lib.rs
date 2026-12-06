//! Date/time range patterns and their guest-visible parts.

#![no_std]
#![forbid(unsafe_code)]

use date::Time;
use date_pattern::{Buffer, Pattern};
use date_style::{Fraction, Options};
use heap::{Heap, HeapHost, copy};
use intl_record::{Data, Parts, Size, Source};
use policy::{Budget, Fault, Resource};
use value::Value;

// English default range pattern, with an en dash as the shared literal.
const SEPARATOR: &[u16] = &[0x20, 0x2013, 0x20];

/// Both endpoints have already been coerced and clipped.
#[derive(Clone, Copy)]
pub enum Request {
    Parts(Time),
    Range(Time, Time),
    RangeParts(Time, Time),
}

impl Request {
    pub async fn render<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        options: Options,
    ) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let (start, end) = match self {
            Self::Parts(time) => (time, None),
            Self::Range(start, end) | Self::RangeParts(start, end) => (start, Some(end)),
        };
        let mut first = Buffer::new();
        let mut last = Buffer::new();
        let left = first
            .render(start, options)
            .map_err(|_| Fault::InvalidState)?;
        let sequence = if let Some(end) = end {
            let right = last.render(end, options).map_err(|_| Fault::InvalidState)?;
            if left.units() == right.units() && same_fields(start, end, options) {
                Sequence::Collapsed(left)
            } else {
                Sequence::Range(left, right)
            }
        } else {
            Sequence::Single(left)
        };
        let text = matches!(self, Self::Range(..));
        let size = sequence.size(text)?;
        heap.reserve(host, budget, size.slots, size.units).await?;
        if text {
            sequence.string(host, budget, heap, size.units)
        } else {
            sequence.parts(host, budget, heap)
        }
    }
}

#[derive(Clone, Copy)]
enum Sequence<'a> {
    Single(Pattern<'a>),
    Collapsed(Pattern<'a>),
    Range(Pattern<'a>, Pattern<'a>),
}

impl Sequence<'_> {
    fn visit<E>(
        self,
        mut part: impl FnMut(&'static str, &[u16], Option<Source>) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        let (first, source) = match self {
            Self::Single(first) => (first, None),
            Self::Collapsed(first) => (first, Some(Source::Shared)),
            Self::Range(first, _) => (first, Some(Source::Start)),
        };
        for field in first.parts() {
            let (kind, text) = field.map_err(|_| Fault::InvalidState)?;
            part(kind, text, source)?;
        }
        if let Self::Range(_, end) = self {
            part("literal", SEPARATOR, Some(Source::Shared))?;
            for field in end.parts() {
                let (kind, text) = field.map_err(|_| Fault::InvalidState)?;
                part(kind, text, Some(Source::End))?;
            }
        }
        Ok(())
    }

    fn size<E>(self, text: bool) -> Result<Size, Fault<E>> {
        let mut size = Size::array();
        self.visit(|kind, units, source| {
            if text {
                size.units = size.units.checked_add(units.len()).ok_or(Fault::Overflow)?;
                Ok(())
            } else {
                size.part(kind, Data::Units(units), source)
            }
        })?;
        Ok(size)
    }

    fn string<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        length: usize,
    ) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let id = heap.create_string(host, budget, length, |_, dest, budget| {
            let mut cursor = 0usize;
            self.visit(|_, units, _| {
                let suffix = dest.get_mut(cursor..).ok_or(Fault::Capacity)?;
                copy(host, budget, units, suffix)?;
                cursor = cursor.checked_add(units.len()).ok_or(Fault::Overflow)?;
                Ok(())
            })?;
            Ok(cursor)
        })?;
        Ok(Value::String(id))
    }

    fn parts<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut batch = heap.batch();
        let array = Parts::new(host, budget, &mut batch)?;
        self.visit(|kind, units, source| {
            array.push(host, budget, &mut batch, kind, Data::Units(units), source)
        })?;
        budget.check(host)?;
        batch.commit();
        Ok(array.value())
    }
}

// Compare all larger units through the displayed precision. Two-digit years,
// narrow month names and repeated weekdays can produce identical text.
// Text equality in the caller additionally checks localized day periods.
fn same_fields(start: Time, end: Time, options: Options) -> bool {
    let offset = options.settings().time_zone.offset_minutes();
    let a = start.components_at(offset);
    let b = end.components_at(offset);
    let f = options.fields();
    let mut relevant = false;
    if let Some(fraction) = f.fraction {
        let truncate = |millis: u32| match fraction {
            Fraction::One => millis.div_euclid(100),
            Fraction::Two => millis.div_euclid(10),
            Fraction::Three => millis,
        };
        if truncate(a.millisecond) != truncate(b.millisecond) {
            return false;
        }
        relevant = true;
    }
    for (visible, equal) in [
        (f.second.is_some(), a.second == b.second),
        (f.minute.is_some(), a.minute == b.minute),
        (f.hour.is_some(), a.hour == b.hour),
        (f.day_period.is_some(), (a.hour < 12) == (b.hour < 12)),
        (f.day.is_some() || f.weekday.is_some(), a.day == b.day),
        (f.month.is_some(), a.month == b.month),
    ] {
        relevant |= visible;
        if relevant && !equal {
            return false;
        }
    }
    a.year == b.year
}
