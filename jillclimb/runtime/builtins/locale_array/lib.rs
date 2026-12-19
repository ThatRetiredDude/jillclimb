//! Static ECMA-402 locale methods. Read and validate the complete request
//! before observing options. Keep selected spellings in metered registers.

#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_intl_option::{Kind, Options, Step};
use jillclimb_intrinsic::{
    Builtin, CollatorMethod, DateTimeFormatMethod, DisplayNamesMethod, DurationFormatMethod,
    IntlMethod, ListFormatMethod, NumberFormatMethod, PluralRulesMethod, RelativeTimeFormatMethod,
};
use jillclimb_locale_list::Available;
use jillclimb_locale_request::{Cursor, ListResume, ListStep};
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::Value;

const TYPE: WorkStep<Resume> =
    WorkStep::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

#[derive(Clone, Copy, Debug)]
pub enum Service {
    Canonical,
    Supported(Available),
}

impl Service {
    /// Select by the function's intrinsic identity, regardless of receiver.
    pub const fn resolve(builtin: Builtin) -> Option<Self> {
        if matches!(
            builtin,
            Builtin::Collator(CollatorMethod::SupportedLocalesOf)
        ) {
            return Some(Self::Supported(Available::Collator));
        }
        if matches!(builtin, Builtin::Intl(IntlMethod::GetCanonicalLocales)) {
            return Some(Self::Canonical);
        }
        let available = if matches!(builtin, Builtin::Intl(IntlMethod::SupportedLocalesOf)) {
            Available::Segmenter
        } else if matches!(
            builtin,
            Builtin::NumberFormat(NumberFormatMethod::SupportedLocalesOf)
                | Builtin::ListFormat(ListFormatMethod::SupportedLocalesOf)
                | Builtin::DurationFormat(DurationFormatMethod::SupportedLocalesOf)
                | Builtin::RelativeTimeFormat(RelativeTimeFormatMethod::SupportedLocalesOf)
        ) {
            Available::Number
        } else if matches!(
            builtin,
            Builtin::PluralRules(PluralRulesMethod::SupportedLocalesOf)
        ) {
            Available::Plural
        } else if matches!(
            builtin,
            Builtin::DisplayNames(DisplayNamesMethod::SupportedLocalesOf)
        ) {
            Available::Display
        } else if matches!(
            builtin,
            Builtin::DateTimeFormat(DateTimeFormatMethod::SupportedLocalesOf)
        ) {
            Available::DateTime
        } else {
            return None;
        };
        Some(Self::Supported(available))
    }

    pub async fn begin<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_payer(budget)?;
        budget.charge_fuel(host, 1).await?;
        if call.new_target.is_some() {
            return Ok(TYPE);
        }
        let step = pin!(jillclimb_locale_request::list(
            host,
            budget,
            heap,
            call.arg(0)
        ))
        .await?;
        let request = match self {
            Self::Canonical => Request::Canonical,
            Self::Supported(service) => Request::Supported(service, call.arg(1)),
        };
        pin!(request.advance(host, budget, heap, &[], step)).await
    }
}

/// Read the options only after the last locale conversion. Save their
/// original identity across both guest calls and work window growth.
#[derive(Clone, Copy, Debug)]
enum Request {
    Canonical,
    Supported(Available, Value),
}

impl Request {
    async fn advance<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        tags: &[Value],
        mut step: ListStep,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            budget.charge_fuel(host, 1).await?;
            let cursor = match step {
                // A sparse array-like request can declare a huge length.
                // Grow only for entries which can reach the result array.
                ListStep::Length { cursor, .. } => cursor,
                ListStep::Item {
                    tag,
                    language,
                    cursor,
                } => {
                    // Both matchers use the same pure availability predicate.
                    let selected = match self {
                        Self::Canonical => true,
                        Self::Supported(service, _) => service.supports(language),
                    };
                    if selected {
                        let slots = tags.len().checked_add(1).ok_or(Fault::Overflow)?;
                        let resume = Resume {
                            count: slots,
                            stage: heap.suspend_getter(Stage::Append(self, tag, cursor))?,
                        };
                        return Ok(WorkStep::Prepare { slots, resume });
                    }
                    cursor
                }
                ListStep::Invoke(call) => {
                    return Ok(WorkStep::Run(call.try_map_resume(|next| {
                        Ok(Resume {
                            count: tags.len(),
                            stage: heap.suspend_getter(Stage::Read(self, next))?,
                        })
                    })?));
                }
                ListStep::End => break,
            };
            step = pin!(jillclimb_locale_request::next(host, budget, heap, cursor)).await?;
        }
        let matcher = match self {
            Self::Canonical => Step::Ready(None),
            Self::Supported(_, options) => {
                let Some(mut options) = Options::coerce(options) else {
                    return Ok(TYPE);
                };
                pin!(options.read(
                    host,
                    budget,
                    heap,
                    &b"localeMatcher".map(u16::from),
                    Kind::String
                ))
                .await?
            }
        };
        pin!(finish(host, budget, heap, tags, matcher)).await
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    count: usize,
    stage: PendingGetter<Stage>,
}

impl Resume {
    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        tags: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<WorkStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_payer(budget)?;
        let stage = self.stage.enter(heap)?;
        budget.charge_fuel(host, 1).await?;
        if tags.len() != self.count {
            return Err(Fault::Capacity);
        }
        let (request, step, prior) = match stage {
            Stage::Read(request, pending) => {
                let step = pin!(jillclimb_locale_request::reply(
                    host, budget, heap, pending, result
                ))
                .await?;
                (request, step, None)
            }
            Stage::Append(request, value, cursor) => {
                if !matches!(result, Ok(Value::Undefined)) {
                    return Err(Fault::InvalidState);
                }
                let step = pin!(jillclimb_locale_request::next(host, budget, heap, cursor)).await?;
                budget.check(host)?;
                let last = tags.last_mut().ok_or(Fault::Capacity)?;
                let prior = core::mem::replace(last, value);
                (request, step, Some(prior))
            }
            Stage::Matcher(pending) => {
                let matcher = pin!(jillclimb_intl_option::resume(
                    host, budget, heap, pending, result
                ))
                .await?;
                return pin!(finish(host, budget, heap, tags, matcher)).await;
            }
        };
        let mut window = Window { tags, prior };
        let next = pin!(request.advance(host, budget, heap, window.tags, step)).await?;
        window.prior = None;
        Ok(next)
    }
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Read(Request, ListResume),
    Append(Request, Value, Cursor),
    Matcher(jillclimb_intl_option::Resume),
}

/// The final append can suspend while reserving the result. Restore the
/// caller's unchanged window if that operation fails or is dropped.
struct Window<'a> {
    tags: &'a mut [Value],
    prior: Option<Value>,
}

impl Drop for Window<'_> {
    fn drop(&mut self) {
        if let Some(value) = self.prior
            && let Some(last) = self.tags.last_mut()
        {
            *last = value;
        }
    }
}

async fn finish<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    tags: &[Value],
    matcher: Step,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    match matcher {
        Step::Invoke(call) => {
            return Ok(WorkStep::Run(call.try_map_resume(|pending| {
                Ok(Resume {
                    count: tags.len(),
                    stage: heap.suspend_getter(Stage::Matcher(pending))?,
                })
            })?));
        }
        Step::Ready(value) => {
            if let Err(error) = jillclimb_locale_list::parse_matcher(host, budget, heap, value)? {
                return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Error(error))));
            }
        }
    }
    let result = pin!(jillclimb_locale_list::collected(host, budget, heap, tags)).await?;
    Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(
        result,
    ))))
}
