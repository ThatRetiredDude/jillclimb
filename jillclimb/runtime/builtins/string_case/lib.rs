//! Unicode case conversion and ECMA-402 `TransformCase`.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_case_mapping::{Case, CaseMapping, Language};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, Render, Strings};
use jillclimb_intrinsic::StringMethod;
use jillclimb_locale_request::{ListResume, ListStep};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_value::{StringId, Value};

const TYPE: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Pending);

#[derive(Clone, Copy, Debug)]
enum Pending {
    Subject(Case, Value, jillclimb_text_primitive::Resume),
    List(Transform, ListResume),
}

#[derive(Clone, Copy, Debug)]
struct Transform {
    subject: Value,
    case: Case,
    language: Option<Language>,
}

impl Transform {
    async fn advance<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut step: ListStep,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            let cursor = match step {
                ListStep::Length { cursor, .. } => cursor,
                ListStep::Item {
                    cursor, language, ..
                } => {
                    // Only the first requested locale affects casing. Later
                    // requests must still be read, converted and validated.
                    if self.language.is_none() {
                        self.language = Some(match &language {
                            b"az\0\0\0\0\0\0" | b"tr\0\0\0\0\0\0" => Language::Turkic,
                            b"lt\0\0\0\0\0\0" => Language::Lithuanian,
                            _ => Language::Default,
                        });
                    }
                    cursor
                }
                ListStep::Invoke(step) => {
                    return Ok(step.map_resume(|next| Resume(Pending::List(self, next))));
                }
                ListStep::End => break,
            };
            step = pin!(jillclimb_locale_request::next(host, budget, heap, cursor)).await?;
        }
        let (length, original) = pin!(self.map(host, budget, heap.strings()?, None)).await?;
        if let Some(id) = original {
            budget.check(host)?;
            return Ok(CallStep::Complete(BuiltinStep::Return(Value::String(id))));
        }
        pin!(heap.reserve(host, budget, 1, length)).await?;
        let mut batch = heap.batch();
        let id = pin!(batch.create_string_async(host, budget, length, self)).await?;
        budget.check(host)?;
        batch.commit();
        Ok(CallStep::Complete(BuiltinStep::Return(Value::String(id))))
    }

    async fn map<H>(
        self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        mut output: Option<&mut [u16]>,
    ) -> Result<(usize, Option<StringId>), Fault<H::Error>>
    where
        H: Host,
    {
        let text = Text::new(self.subject)?.ok_or(Fault::InvalidState)?;
        let language = self.language.unwrap_or(Language::Default);
        let input = text.units(strings)?;
        let mut original = if let Value::String(id) = self.subject
            && output.is_none()
        {
            Some(id)
        } else {
            None
        };
        let mut used = 0usize;
        for chunk in CaseMapping::new(input, self.case, language) {
            // Contextual lookahead can produce an empty chunk.
            budget.charge_fuel(host, 1).await?;
            let end = used.checked_add(chunk.len()).ok_or(Fault::Overflow)?;
            if let Some(destination) = output.as_deref_mut() {
                let part = destination.get_mut(used..end).ok_or(Fault::Capacity)?;
                jillclimb_heap::copy_funded(host, budget, chunk, part).await?;
            } else if original.is_some() && input.get(used..end) != Some(chunk) {
                // A metered step emits at most three units. Compare at the
                // output offset so lookahead and deletions can emit nothing.
                original = None;
            }
            used = end;
        }
        if used != input.len() {
            original = None;
        }
        Ok((used, original))
    }
}

impl<H: Host> Render<H> for Transform {
    async fn render(
        self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        output: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>> {
        let (used, _) = pin!(self.map(host, budget, strings, output)).await?;
        Ok(used)
    }
}

pub const fn handles(method: StringMethod) -> bool {
    matches!(
        method,
        StringMethod::ToUpperCase
            | StringMethod::ToLowerCase
            | StringMethod::ToLocaleUpperCase
            | StringMethod::ToLocaleLowerCase
    )
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: StringMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    if !handles(method) {
        return Err(Fault::InvalidState);
    }
    if call.new_target.is_some() || matches!(call.receiver, Value::Undefined | Value::Null) {
        return Ok(TYPE);
    }
    let locales = if matches!(
        method,
        StringMethod::ToLocaleUpperCase | StringMethod::ToLocaleLowerCase
    ) {
        call.arg(0)
    } else {
        Value::Undefined
    };
    let case = if matches!(
        method,
        StringMethod::ToLocaleUpperCase | StringMethod::ToUpperCase
    ) {
        Case::Upper
    } else {
        Case::Lower
    };
    let step = pin!(jillclimb_text_primitive::begin(
        host,
        budget,
        heap,
        call.receiver
    ))
    .await?;
    pin!(subject(host, budget, heap, case, locales, step)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    match resume.0 {
        Pending::Subject(case, locales, next) => {
            let step = pin!(jillclimb_text_primitive::resume(
                host, budget, heap, next, result
            ))
            .await?;
            pin!(subject(host, budget, heap, case, locales, step)).await
        }
        Pending::List(transform, next) => {
            let step = pin!(jillclimb_locale_request::reply(
                host, budget, heap, next, result
            ))
            .await?;
            pin!(transform.advance(host, budget, heap, step)).await
        }
    }
}

async fn subject<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    case: Case,
    locales: Value,
    step: CallStep<jillclimb_text_primitive::Resume>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(subject)) = step else {
        return Ok(step.map_resume(|next| Resume(Pending::Subject(case, locales, next))));
    };
    let Some(text) = Text::new(subject)? else {
        return Ok(TYPE);
    };
    text.units(heap.strings()?)?;
    let transform = Transform {
        subject,
        case,
        language: None,
    };
    let step = if matches!(locales, Value::Undefined) {
        ListStep::End
    } else {
        pin!(jillclimb_locale_request::list(host, budget, heap, locales)).await?
    };
    pin!(transform.advance(host, budget, heap, step)).await
}
