//! Date/time range patterns and their guest-visible parts.

#![no_std]

use core::ops::Range;
use core::pin::pin;

use jillclimb_date::{Moment, Time};
use jillclimb_date_pattern::{Buffer, Pattern};
use jillclimb_date_style::{Language, Options};
use jillclimb_heap::{Heap, HeapHost, copy};
use jillclimb_intl_record::{Data, Parts, Size, Source};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::Value;

/// Endpoints have passed the appropriate Date or Temporal checks.
#[derive(Clone, Copy)]
pub enum Request<T = Time> {
    Parts(T),
    Range(T, T),
    RangeParts(T, T),
}

impl<T: Copy + Into<Moment>> Request<T> {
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
        budget.charge_fuel(host, 1).await?;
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
            if left.same_fields(right, options) {
                Sequence::Collapsed(left)
            } else {
                Sequence::Range(
                    left,
                    right,
                    left.varying(right, options),
                    options.settings().language,
                )
            }
        } else {
            Sequence::Single(left)
        };
        let text = matches!(self, Self::Range(..));
        let size = sequence.size(text)?;
        pin!(heap.reserve(host, budget, size.slots, size.units)).await?;
        if text {
            sequence.string(host, budget, heap, size.units)
        } else {
            sequence.parts(host, budget, heap)
        }
    }
}

enum Sequence<'a> {
    Single(Pattern<'a>),
    Collapsed(Pattern<'a>),
    Range(Pattern<'a>, Pattern<'a>, Range<usize>, Language),
}

impl Sequence<'_> {
    fn visit<E>(
        &self,
        mut part: impl FnMut(&'static str, &[u16], Option<Source>) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        match self {
            Self::Single(first) | Self::Collapsed(first) => {
                let source = matches!(self, Self::Collapsed(_)).then_some(Source::Shared);
                for field in first.parts() {
                    let (kind, units) = field.map_err(|_| Fault::InvalidState)?;
                    part(kind, units, source)?;
                }
            }
            Self::Range(start, end, varying, language) => {
                for (i, field) in (0..varying.end).zip(start.parts()) {
                    let (kind, units) = field.map_err(|_| Fault::InvalidState)?;
                    let source = if i < varying.start {
                        Source::Shared
                    } else {
                        Source::Start
                    };
                    part(kind, units, Some(source))?;
                }
                let separator: &[u16] = if *language == Language::Japanese {
                    &[0xff5e]
                } else {
                    &[0x20, 0x2013, 0x20]
                };
                part("literal", separator, Some(Source::Shared))?;
                let fields = end.parts();
                for (i, field) in (varying.start..fields.len()).zip(fields.skip(varying.start)) {
                    let (kind, units) = field.map_err(|_| Fault::InvalidState)?;
                    let source = if i < varying.end {
                        Source::End
                    } else {
                        Source::Shared
                    };
                    part(kind, units, Some(source))?;
                }
            }
        }
        Ok(())
    }

    fn size<E>(&self, text: bool) -> Result<Size, Fault<E>> {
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
