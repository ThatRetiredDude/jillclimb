//! Native `RegExp` operations on realm-owned objects and strings.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{BuiltinStep, Call};
use heap::{Heap, HeapHost};
use intrinsic::RegExpMethod;
use policy::{Budget, Fault, Resource};

pub use regexp_exec::{MatchFrame, MatchHost};
pub use regexp_instance::create;

/// Pin each child in the parent future. In debug builds, awaiting each
/// handler by value can reserve native stack for all branches at once.
pub async fn dispatch<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: RegExpMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    match method {
        RegExpMethod::Constructor => {
            pin!(regexp_instance::constructor(host, budget, heap, call)).await
        }
        RegExpMethod::Compile => pin!(regexp_instance::compile(host, budget, heap, call)).await,
        RegExpMethod::Exec | RegExpMethod::Test => {
            pin!(regexp_exec::call(host, budget, heap, method, call)).await
        }
        RegExpMethod::Match
        | RegExpMethod::Search
        | RegExpMethod::MatchAll
        | RegExpMethod::Next => pin!(regexp_symbols::call(host, budget, heap, method, call)).await,
        RegExpMethod::Replace => pin!(regexp_replace::call(host, budget, heap, call)).await,
        RegExpMethod::Split => pin!(regexp_split::call(host, budget, heap, call)).await,
        RegExpMethod::Escape => pin!(regexp_get::escape(host, budget, heap, call.arg(0))).await,
        RegExpMethod::Species => Ok(BuiltinStep::Return(call.receiver)),
        RegExpMethod::Source => pin!(regexp_get::source(host, budget, heap, call.receiver)).await,
        RegExpMethod::Flags => pin!(regexp_get::flags(host, budget, heap, call.receiver)).await,
        RegExpMethod::ToString => {
            pin!(regexp_get::to_string(host, budget, heap, call.receiver)).await
        }
        RegExpMethod::HasIndices
        | RegExpMethod::Global
        | RegExpMethod::IgnoreCase
        | RegExpMethod::Multiline
        | RegExpMethod::DotAll
        | RegExpMethod::Unicode
        | RegExpMethod::UnicodeSets
        | RegExpMethod::Sticky => regexp_get::has_flag(heap, call.receiver, method),
    }
}
