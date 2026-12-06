//! `String.prototype.replace` and `replaceAll` on primitive inputs.

#![forbid(unsafe_code)]
#![no_std]

use call::{BuiltinStep, Call, ErrorKind};
use coerce::Text;
use heap::{Heap, HeapHost, Strings};
use intrinsic::StringMethod;
use policy::{Budget, Fault, Host, Resource};
use strings::Search;
use substitution::{Piece, Template};
use value::Value;

struct Replace {
    input: Text,
    needle: Text,
    template: Text,
    first: usize,
    all: bool,
}

impl Replace {
    // Immutable primitives have no intervening guest effects. Walk the matches
    // twice to reserve exact output space without a list of positions.
    fn render<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        mut dest: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>>
    where
        H: Host,
    {
        let input = self.input.units(strings)?;
        let needle = self.needle.units(strings)?;
        let template = self.template.units(strings)?;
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
        let mut pos = self.first;
        let mut last = 0;
        loop {
            budget.charge(host, Resource::Fuel, 1)?;
            append(input.get(last..pos).ok_or(Fault::InvalidState)?, budget)?;
            last = pos.checked_add(needle.len()).ok_or(Fault::Overflow)?;
            let mut scan = Template::new(0, false);
            while let Some(piece) =
                scan.next(template, || budget.charge(host, Resource::Fuel, 1))?
            {
                let text = match piece {
                    Piece::Text(range) => template.get(range),
                    Piece::Prefix => input.get(..pos),
                    Piece::Match => Some(needle),
                    Piece::Suffix => input.get(last..),
                    Piece::Capture(_) | Piece::Named(_) => return Err(Fault::InvalidState),
                };
                append(text.ok_or(Fault::InvalidState)?, budget)?;
            }
            if !self.all || pos == input.len() {
                break;
            }
            let from = pos
                .checked_add(needle.len().max(1))
                .ok_or(Fault::Overflow)?;
            let Some(index) = strings::Text::new(input).search(
                Search::IndexOf,
                needle,
                i64::try_from(from).map_err(|_| Fault::Overflow)?,
                || budget.charge(host, Resource::Fuel, 1),
            )?
            else {
                break;
            };
            pos = index;
        }
        append(input.get(last..).ok_or(Fault::InvalidState)?, budget)?;
        Ok(written)
    }
}

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: StringMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if !matches!(method, StringMethod::Replace | StringMethod::ReplaceAll) {
        return Err(Fault::InvalidState);
    }
    if call.new_target.is_some() || matches!(call.receiver, Value::Undefined | Value::Null) {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    }
    // TODO(anp) Resume IsRegExp and Symbol.replace calls before receiver
    // coercion once the VM can invoke arbitrary guest methods.
    if matches!(call.arg(0), Value::Object(_)) {
        return Err(Fault::Unsupported);
    }
    let Some(input) = Text::new(call.receiver)? else {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    };
    budget.charge(host, Resource::Fuel, 1)?;
    let Some(needle) = Text::new(call.arg(0))? else {
        return Ok(BuiltinStep::Error(ErrorKind::Type));
    };
    budget.charge(host, Resource::Fuel, 1)?;
    let replacement = call.arg(1);
    let template = if let Value::Object(id) = replacement
        && heap.kind(id)?.is_callable()
    {
        None
    } else {
        let Some(text) = Text::new(replacement)? else {
            return Ok(BuiltinStep::Error(ErrorKind::Type));
        };
        Some(text)
    };
    let strings = heap.strings()?;
    let first = strings::Text::new(input.units(strings)?).search(
        Search::IndexOf,
        needle.units(strings)?,
        0,
        || budget.charge(host, Resource::Fuel, 1),
    )?;
    let Some(first) = first else {
        if !matches!(call.receiver, Value::String(_)) {
            let len = input.units(strings)?.len();
            heap.reserve(host, budget, 1, len).await?;
        }
        return Ok(BuiltinStep::Return(Value::String(
            input.intern(host, budget, heap)?,
        )));
    };
    // TODO(anp) Resume a callable replacement in an explicit guest frame.
    let replace = Replace {
        input,
        needle,
        template: template.ok_or(Fault::Unsupported)?,
        first,
        all: method == StringMethod::ReplaceAll,
    };
    let len = replace.render(host, budget, strings, None)?;
    heap.reserve(host, budget, 1, len).await?;
    let result = heap.create_string(host, budget, len, |strings, dest, budget| {
        replace.render(host, budget, strings, Some(dest))
    })?;
    Ok(BuiltinStep::Return(Value::String(result)))
}
