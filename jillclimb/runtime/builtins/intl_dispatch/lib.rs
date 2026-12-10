//! Intl calls that only require a realm heap. The VM handles methods
//! that need its `BigInt` store or a variable-size argument window first.
#![no_std]

use core::pin::pin;

use jillclimb_call::{Call, CallStep};
use jillclimb_clock::ClockHost;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{
    Builtin, DateTimeFormatMethod, DisplayNamesMethod, IntlMethod, LocaleMethod,
    RelativeTimeFormatMethod, StringMethod,
};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_value::{ObjectId, Value};

// Poll into one result slot, including in unoptimized builds.
macro_rules! invoke {
    ($slot:ident, $family:ident, $handler:expr) => {
        pin!(jillclimb_call::wrap(
            pin!($handler),
            Resume::$family,
            &mut $slot
        ))
        .await
    };
}

/// Selected by the built-in's internal identity or a cached function's brand.
pub struct Method(Entry);

impl Method {
    pub const fn select(builtin: Builtin) -> Option<Self> {
        if matches!(
            builtin,
            Builtin::Collator(_) | Builtin::String(StringMethod::LocaleCompare)
        ) {
            return Some(Self(Entry::Collator(builtin)));
        }
        if let Builtin::DateTimeFormat(method) = builtin {
            return Some(Self(Entry::DateTimeFormat(method)));
        }
        if let Some(class) = jillclimb_date_format_call::TemporalClass::date_locale(builtin) {
            return Some(Self(Entry::DateLocale(class)));
        }
        if let Builtin::DisplayNames(method) = builtin {
            return Some(Self(Entry::DisplayNames(method)));
        }
        if let Builtin::Intl(method) = builtin {
            return Some(Self(Entry::Intl(method)));
        }
        if let Builtin::Locale(method) = builtin {
            return Some(Self(Entry::Locale(method)));
        }
        if let Builtin::RelativeTimeFormat(method) = builtin {
            return Some(Self(Entry::RelativeTimeFormat(method)));
        }
        None
    }

    pub fn bound<H>(heap: &Heap<H>, owner: ObjectId) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let kind = heap.kind(owner)?;
        if matches!(kind, ObjectKind::Collator { .. }) {
            return Ok(Self(Entry::Compare(owner)));
        }
        if matches!(kind, ObjectKind::DateTimeFormat { .. }) {
            return Ok(Self(Entry::FormatDate(owner)));
        }
        Err(Fault::InvalidState)
    }

    pub async fn begin<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + ClockHost<<H as Host>::Error>,
    {
        let mut output = Err(Fault::InvalidState);
        match self.0 {
            Entry::Collator(builtin) => invoke!(
                output,
                Collator,
                jillclimb_collator_builtin::begin(host, budget, heap, builtin, call)
            ),
            Entry::Compare(owner) => invoke!(
                output,
                Collator,
                jillclimb_collator_builtin::invoke(host, budget, heap, owner, call)
            ),
            Entry::DateTimeFormat(method) => invoke!(
                output,
                DateTimeFormat,
                jillclimb_date_format_call::begin(host, budget, heap, method, call)
            ),
            Entry::DateLocale(class) => invoke!(
                output,
                DateTimeFormat,
                jillclimb_date_format_call::locale(host, budget, heap, class, call)
            ),
            Entry::FormatDate(owner) => invoke!(
                output,
                DateTimeFormat,
                jillclimb_date_format_call::invoke(host, budget, heap, owner, call)
            ),
            Entry::DisplayNames(method) => invoke!(
                output,
                DisplayNames,
                jillclimb_display_builtin::begin(host, budget, heap, method, call)
            ),
            Entry::Intl(method) => invoke!(
                output,
                Intl,
                jillclimb_intl_builtin::begin(host, budget, heap, method, call)
            ),
            Entry::Locale(method) => invoke!(
                output,
                Locale,
                jillclimb_locale_builtin::begin(host, budget, heap, method, call)
            ),
            Entry::RelativeTimeFormat(method) => invoke!(
                output,
                RelativeTimeFormat,
                jillclimb_relative_call::begin(host, budget, heap, method, call)
            ),
        }
        output
    }
}

enum Entry {
    Collator(Builtin),
    Compare(ObjectId),
    DateTimeFormat(DateTimeFormatMethod),
    DateLocale(jillclimb_date_format_call::TemporalClass),
    FormatDate(ObjectId),
    DisplayNames(DisplayNamesMethod),
    Intl(IntlMethod),
    Locale(LocaleMethod),
    RelativeTimeFormat(RelativeTimeFormatMethod),
}

#[derive(Clone, Copy, Debug)]
pub enum Resume {
    Collator(jillclimb_collator_builtin::Resume),
    DateTimeFormat(jillclimb_date_format_call::Resume),
    DisplayNames(jillclimb_display_builtin::Resume),
    Intl(jillclimb_intl_builtin::Resume),
    Locale(jillclimb_locale_builtin::Resume),
    RelativeTimeFormat(jillclimb_relative_call::Resume),
}

impl Resume {
    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut output = Err(Fault::InvalidState);
        match self {
            Self::Collator(next) => invoke!(
                output,
                Collator,
                jillclimb_collator_builtin::resume(host, budget, heap, next, call, result)
            ),
            Self::DateTimeFormat(next) => invoke!(
                output,
                DateTimeFormat,
                jillclimb_date_format_call::resume(host, budget, heap, next, call, result)
            ),
            Self::DisplayNames(next) => invoke!(
                output,
                DisplayNames,
                jillclimb_display_builtin::resume(host, budget, heap, next, result)
            ),
            Self::Intl(next) => invoke!(
                output,
                Intl,
                jillclimb_intl_builtin::resume(host, budget, heap, next, call, result)
            ),
            Self::Locale(next) => invoke!(
                output,
                Locale,
                jillclimb_locale_builtin::resume(host, budget, heap, next, result)
            ),
            Self::RelativeTimeFormat(next) => invoke!(
                output,
                RelativeTimeFormat,
                jillclimb_relative_call::resume(host, budget, heap, next, call, result)
            ),
        }
        output
    }
}
