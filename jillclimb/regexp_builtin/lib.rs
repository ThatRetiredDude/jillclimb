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
    invocation: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost + MatchHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if method == RegExpMethod::Constructor {
        return pin!(regexp_instance::constructor(host, budget, heap, invocation)).await;
    }
    if method == RegExpMethod::Compile {
        return pin!(regexp_instance::compile(host, budget, heap, invocation)).await;
    }
    if matches!(method, RegExpMethod::Exec | RegExpMethod::Test) {
        return pin!(regexp_exec::call(host, budget, heap, method, invocation)).await;
    }
    if matches!(method, RegExpMethod::Match | RegExpMethod::Search) {
        return pin!(regexp_symbols::call(host, budget, heap, method, invocation)).await;
    }
    if method == RegExpMethod::Replace {
        return pin!(regexp_replace::call(host, budget, heap, invocation)).await;
    }
    if method == RegExpMethod::Split {
        return pin!(regexp_split::call(host, budget, heap, invocation)).await;
    }
    pin!(call(host, budget, heap, method, invocation)).await
}

// TODO(anp) Fold this accessor-only path into dispatch once the VM host
// implements the matcher storage interface.
pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: RegExpMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    match method {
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
        // TODO(anp) Wire in symbol methods and resumable guest calls.
        RegExpMethod::Constructor
        | RegExpMethod::Compile
        | RegExpMethod::Exec
        | RegExpMethod::Test
        | RegExpMethod::Match
        | RegExpMethod::MatchAll
        | RegExpMethod::Replace
        | RegExpMethod::Search
        | RegExpMethod::Split
        | RegExpMethod::Next => Err(Fault::Unsupported),
    }
}
