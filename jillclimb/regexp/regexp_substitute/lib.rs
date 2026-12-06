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
    Template(StringId),
}

/// Each record starts with the matched string and position. Functional
/// records end with the validated primitive result. Template records hold
/// a count, converted captures, a named-groups flag and one converted
/// value per named reference, in encounter order.
#[derive(Clone, Copy, Debug)]
pub struct Subject {
    pub input: StringId,
    pub replacement: Replacement,
}

impl Subject {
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
            let Some((&[Value::String(id), position, material], tail)) =
                records.split_first_chunk::<3>()
            else {
                return Err(Fault::InvalidState);
            };
            records = tail;
            let matched = strings.get(id).ok_or(Fault::InvalidState)?;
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
                    let template = strings.get(template).ok_or(Fault::InvalidState)?;
                    let count = index(material)?;
                    let (captures, tail) =
                        records.split_at_checked(count).ok_or(Fault::InvalidState)?;
                    let Some((&Value::Boolean(named), tail)) = tail.split_first() else {
                        return Err(Fault::InvalidState);
                    };
                    records = tail;
                    let mut scanner = Template::new(count, named);
                    while let Some(piece) =
                        scanner.next(template, || budget.charge(host, Resource::Fuel, 1))?
                    {
                        let text = match piece {
                            Piece::Text(range) => template.get(range),
                            Piece::Match => Some(matched),
                            Piece::Prefix => subject.get(..pos),
                            Piece::Suffix => subject.get(end.min(subject.len())..),
                            Piece::Capture(number) => {
                                let i = number.checked_sub(1).ok_or(Fault::InvalidState)?;
                                capture(strings, *captures.get(i).ok_or(Fault::InvalidState)?)
                            }
                            Piece::Named(_) => {
                                let (value, tail) =
                                    records.split_first().ok_or(Fault::InvalidState)?;
                                records = tail;
                                capture(strings, *value)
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

fn capture(strings: Strings<'_>, value: Value) -> Option<&[u16]> {
    if let Value::String(id) = value {
        strings.get(id)
    } else if matches!(value, Value::Undefined) {
        Some(&[])
    } else {
        None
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
