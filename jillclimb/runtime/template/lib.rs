//! ECMA-262 `GetTemplateObject` for a verified site in retained code.

#![no_std]

use core::num::NonZeroU32;
use core::pin::pin;

use jillclimb_bytecode::{Constant, ConstantId, Instruction, Program, Target, Text};
use jillclimb_heap::{Heap, HeapHost, TemplateSite, TemplateStrings};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_snapshot::{Decoder, Reader, SnapshotError};
use jillclimb_value::ObjectId;

struct Parts<'a, B> {
    program: &'a Program<B>,
    first: ConstantId,
    count: u32,
}

impl<'a, B: AsRef<[u8]>> Parts<'a, B> {
    fn at(program: &'a Program<B>, target: Target) -> Option<Self> {
        let Instruction::Template { first, count, .. } = program.instruction(target)? else {
            return None;
        };
        Some(Self {
            program,
            first,
            count,
        })
    }

    fn pair<E>(&self, index: u32) -> Result<(Option<Text>, Text), Fault<E>> {
        let offset = index.checked_mul(2).ok_or(Fault::Overflow)?;
        let first = self.first.0.checked_add(offset).ok_or(Fault::Overflow)?;
        let second = first.checked_add(1).ok_or(Fault::Overflow)?;
        let cooked = match self.program.constant(ConstantId(first)) {
            Some(Constant::String(text)) => Some(text),
            Some(Constant::Undefined) => None,
            _ => return Err(Fault::InvalidState),
        };
        let Some(Constant::String(raw)) = self.program.constant(ConstantId(second)) else {
            return Err(Fault::InvalidState);
        };
        Ok((cooked, raw))
    }

    fn check_text<H, R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        text: Text,
        actual: &[u16],
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let mut expected = self.program.text(text).ok_or(SnapshotError::Invalid)?;
        if expected.len() != actual.len() {
            return Err(SnapshotError::Invalid);
        }
        for chunk in actual.chunks(256) {
            input.check()?;
            for &unit in chunk {
                if expected.next() != Some(unit) {
                    return Err(SnapshotError::Invalid);
                }
            }
        }
        Ok(())
    }

    async fn capacity<H>(
        &self,
        host: &H,
        budget: &mut Budget,
    ) -> Result<(usize, usize), Fault<H::Error>>
    where
        H: Host,
    {
        // Two arrays, the raw property and key, and the template map entry.
        let mut slots = 5usize;
        let mut units = "raw".len();
        for index in 0..self.count {
            budget.charge_fuel(host, 1).await?;
            let (cooked, raw) = self.pair(index)?;
            slots = slots.checked_add(2).ok_or(Fault::Overflow)?;
            for text in cooked.into_iter().chain([raw]) {
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
                let len = usize::try_from(text.len).map_err(|_| Fault::Overflow)?;
                units = units.checked_add(len).ok_or(Fault::Overflow)?;
            }
            // Single UTF-16 units already have implicit string handles.
            if index >= 10 {
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
                let digits = index.checked_ilog10().ok_or(Fault::InvalidState)?;
                let digits = usize::try_from(digits).map_err(|_| Fault::Overflow)?;
                units = units.checked_add(digits).ok_or(Fault::Overflow)?;
                units = units.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        Ok((slots, units))
    }

    async fn publish<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        site: TemplateSite,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let length = NonZeroU32::new(self.count).ok_or(Fault::InvalidState)?;
        pin!(heap.create_template(host, budget, site, length, |index| {
            let (cooked, raw) = self.pair(index)?;
            let text = |t| self.program.literal(t).ok_or(Fault::InvalidState);
            Ok(TemplateStrings {
                cooked: cooked.map(text).transpose()?,
                raw: text(raw)?,
            })
        }))
        .await
    }
}

/// Resolve the site and its strings from the realm's retained code table.
/// Identical text at separate sites never shares a template object.
pub async fn get<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    programs: &Programs<H>,
    id: CodeId,
    target: Target,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost + ProgramHost,
{
    let program = programs.invocation(budget, heap, id)?;
    budget.charge_fuel(host, 1).await?;
    let parts = Parts::at(&program, target).ok_or(Fault::InvalidState)?;
    let site = TemplateSite {
        program: id.0,
        target: target.0,
    };
    if let Some(object) = pin!(heap.template(host, budget, site)).await? {
        return Ok(object);
    }
    let (slots, units) = pin!(parts.capacity(host, budget)).await?;
    pin!(heap.reserve(host, budget, slots, units)).await?;
    pin!(parts.publish(host, budget, heap, site)).await
}

/// Check every staged site and its exact UTF-16 contents against retained code.
/// Validation polls cancellation and leaves guest fuel unchanged.
pub fn check_snapshot<H, R>(
    input: &mut Decoder<'_, H, R>,
    heap: &Heap<H>,
    programs: &Programs<H>,
) -> Result<(), SnapshotError<H::Error, R::Error>>
where
    H: HeapHost + ProgramHost,
    R: Reader,
{
    let result = heap.check_templates(input, |input, part| {
        let program = programs
            .borrowed(CodeId(part.site.program))
            .map_err(SnapshotError::link)?;
        let parts = Parts::at(&program, Target(part.site.target)).ok_or(SnapshotError::Invalid)?;
        if parts.count != part.length {
            return Err(SnapshotError::Invalid);
        }
        let (cooked, raw) = parts.pair(part.index)?;
        match (cooked, part.cooked) {
            (None, None) => {}
            (Some(text), Some(actual)) => parts.check_text(input, text, actual)?,
            _ => return Err(SnapshotError::Invalid),
        }
        parts.check_text(input, raw, part.raw)
    });
    if matches!(result, Err(SnapshotError::Fault(Fault::InvalidState))) {
        return Err(SnapshotError::Invalid);
    }
    result
}
