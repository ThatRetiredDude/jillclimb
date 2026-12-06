//! Assemble completed `RegExp` replacements from an immutable frame window.
//! No guest access or conversion callback takes place during either pass.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use coerce::Text;
use heap::{Heap, HeapHost, Strings};
use length::Length;
use policy::{Budget, Fault, Host, Resource};
use substitution::{Piece, Template};
use value::{ObjectId, StringId, Value};

#[derive(Clone, Copy, Debug)]
pub enum Replacement {
    Function(ObjectId),
    Template(Value),
}

/// Each record starts with the matched spelling and position. Functional
/// records end with the validated primitive result. Template records hold
/// a count, capture pairs, a named-groups flag and one capture
/// pair per named reference, in encounter order.
#[derive(Clone, Copy, Debug)]
pub struct Subject {
    pub input: StringId,
    pub replacement: Replacement,
}

impl Subject {
    /// Convert the current row to callable arguments in place. Its first
    /// two registers survive for the eventual substitution. Each pair
    /// narrows to a single argument without overwriting unread captures.
    pub async fn arguments<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        row: &mut [Value],
        groups: Value,
    ) -> Result<usize, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        let Some(([matched, position, output], pairs)) = row.split_first_chunk_mut::<3>() else {
            return Err(Fault::Capacity);
        };
        let count = index(*output)?;
        let named = !matches!(groups, Value::Undefined);
        let length = count
            .checked_add(if named { 4 } else { 3 })
            .ok_or(Fault::Overflow)?;
        if pairs.len() < length.checked_sub(1).ok_or(Fault::Overflow)?
            || pairs.len() < Capture::width(count)?
        {
            return Err(Fault::Capacity);
        }
        let word = Text::new(*matched)?.ok_or(Fault::InvalidState)?;
        let mut slots = usize::from(word.inline().is_some());
        let mut units = word.inline().map_or(0, <[u16]>::len);
        for i in 0..count {
            budget.charge(host, Resource::Fuel, 1)?;
            if let Some(text) = Capture::read(pairs, i)?.text()?
                && let Some(inline) = text.inline()
            {
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
                units = units.checked_add(inline.len()).ok_or(Fault::Overflow)?;
            }
        }
        if slots != 0 {
            pin!(heap.reserve(host, budget, slots, units)).await?;
        }
        let mut batch = heap.batch();
        *matched = Value::String(word.intern(host, budget, &mut batch)?);
        *output = *matched;
        for i in 0..count {
            budget.charge(host, Resource::Fuel, 1)?;
            let arg = if let Some(text) = Capture::read(pairs, i)?.text()? {
                Value::String(text.intern(host, budget, &mut batch)?)
            } else {
                Value::Undefined
            };
            *pairs.get_mut(i).ok_or(Fault::Capacity)? = arg;
        }
        let Some([pos, input, extra @ ..]) = pairs.get_mut(count..) else {
            return Err(Fault::Capacity);
        };
        *pos = *position;
        *input = Value::String(self.input);
        if named {
            *extra.first_mut().ok_or(Fault::Capacity)? = groups;
        }
        budget.check(host)?;
        batch.commit();
        Ok(length)
    }

    pub async fn finish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        records: &[Value],
    ) -> Result<StringId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        if records.is_empty() {
            return Ok(self.input);
        }
        let len = self.render(host, budget, heap.strings()?, records, None)?;
        pin!(heap.reserve(host, budget, 1, len)).await?;
        let mut batch = heap.batch();
        let id = batch.create_string(host, budget, len, |strings, output, budget| {
            let used = self.render(host, budget, strings, records, Some(output))?;
            if used != len {
                return Err(Fault::InvalidState);
            }
            Ok(len)
        })?;
        budget.check(host)?;
        batch.commit();
        Ok(id)
    }

    fn render<H>(
        self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        mut records: &[Value],
        mut dest: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>>
    where
        H: Host,
    {
        let subject = strings.get(self.input).ok_or(Fault::InvalidState)?;
        let mut written = 0usize;
        let mut append = |text: &[u16], budget: &mut Budget| {
            let end = written.checked_add(text.len()).ok_or(Fault::Overflow)?;
            if let Some(dest) = dest.as_deref_mut() {
                let tail = dest.get_mut(written..end).ok_or(Fault::Capacity)?;
                heap::copy(host, budget, text, tail)?;
            }
            written = end;
            Ok::<_, Fault<H::Error>>(())
        };
        let mut next = 0usize;
        while !records.is_empty() {
            budget.charge(host, Resource::Fuel, 1)?;
            let Some((&[matched, position, material], tail)) = records.split_first_chunk::<3>()
            else {
                return Err(Fault::InvalidState);
            };
            records = tail;
            let word = Text::new(matched)?.ok_or(Fault::InvalidState)?;
            let matched = word.units(strings)?;
            let pos = index(position)?;
            let end = pos.checked_add(matched.len()).ok_or(Fault::Overflow)?;
            if pos > subject.len() {
                return Err(Fault::InvalidState);
            }
            // A custom exec may produce overlapping matches or matched
            // text longer than the subject. Its getter effects have already
            // occurred even if this replacement contributes nothing.
            let include = pos >= next;
            if include {
                append(subject.get(next..pos).ok_or(Fault::InvalidState)?, budget)?;
                next = end;
            }
            match self.replacement {
                Replacement::Function(_) => {
                    let text = Text::new(material)?.ok_or(Fault::InvalidState)?;
                    if include {
                        append(text.units(strings)?, budget)?;
                    }
                }
                Replacement::Template(template) => {
                    let text = Text::new(template)?.ok_or(Fault::InvalidState)?;
                    let template = text.units(strings)?;
                    let count = index(material)?;
                    let (captures, tail) = records
                        .split_at_checked(Capture::width(count)?)
                        .ok_or(Fault::InvalidState)?;
                    let Some((&Value::Boolean(named), tail)) = tail.split_first() else {
                        return Err(Fault::InvalidState);
                    };
                    records = tail;
                    let mut scanner = Template::new(count, named);
                    while let Some(piece) =
                        scanner.next(template, || budget.charge(host, Resource::Fuel, 1))?
                    {
                        let capture;
                        let text = match piece {
                            Piece::Text(range) => template.get(range),
                            Piece::Match => Some(matched),
                            Piece::Prefix => subject.get(..pos),
                            Piece::Suffix => subject.get(end.min(subject.len())..),
                            Piece::Capture(_) | Piece::Named(_) => {
                                let value = if let Piece::Capture(number) = piece {
                                    let i = number.checked_sub(1).ok_or(Fault::InvalidState)?;
                                    Capture::read(captures, i)?
                                } else {
                                    let value = Capture::read(records, 0)?;
                                    records = records
                                        .get(Capture::width(1)?..)
                                        .ok_or(Fault::InvalidState)?;
                                    value
                                };
                                let Some(text) = value.text()? else { continue };
                                capture = text;
                                Some(capture.units(strings)?)
                            }
                        }
                        .ok_or(Fault::InvalidState)?;
                        if include {
                            append(text, budget)?;
                        }
                    }
                }
            }
        }
        append(
            subject
                .get(next.min(subject.len())..)
                .ok_or(Fault::InvalidState)?,
            budget,
        )?;
        Ok(written)
    }
}

/// Missing captures and a present value whose conversion returned
/// `undefined` are different. Keep the presence bit in private registers
/// rather than materializing a string that can outlive a later failure.
#[derive(Clone, Copy, Debug)]
pub enum Capture {
    Absent,
    Present(Value),
}

impl Capture {
    pub fn width<E>(count: usize) -> Result<usize, Fault<E>> {
        count.checked_mul(2).ok_or(Fault::Overflow)
    }

    pub fn read<E>(values: &[Value], index: usize) -> Result<Self, Fault<E>> {
        let Some(&[Value::Boolean(present), value, ..]) = values.get(Self::width(index)?..) else {
            return Err(Fault::InvalidState);
        };
        if present {
            Ok(Self::Present(value))
        } else if matches!(value, Value::Undefined) {
            Ok(Self::Absent)
        } else {
            Err(Fault::InvalidState)
        }
    }

    pub fn write<E>(self, values: &mut [Value], index: usize) -> Result<(), Fault<E>> {
        let pair = values
            .get_mut(Self::width(index)?..)
            .and_then(<[Value]>::first_chunk_mut::<2>)
            .ok_or(Fault::Capacity)?;
        *pair = match self {
            Self::Absent => [Value::Boolean(false), Value::Undefined],
            Self::Present(value) => [Value::Boolean(true), value],
        };
        Ok(())
    }

    pub fn text<E>(self) -> Result<Option<Text>, Fault<E>> {
        match self {
            Self::Absent => Ok(None),
            Self::Present(value) => Ok(Some(Text::new(value)?.ok_or(Fault::InvalidState)?)),
        }
    }
}

/// Frame offsets and capture counts must round-trip exactly.
fn index<E>(value: Value) -> Result<usize, Fault<E>> {
    let Value::Number(n) = value else {
        return Err(Fault::InvalidState);
    };
    let length = Length::from_number(n);
    if length.number().to_bits() != n.to_bits() {
        return Err(Fault::InvalidState);
    }
    Ok(length.get())
}
