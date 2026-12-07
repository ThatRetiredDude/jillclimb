//! Static semantics of ECMAScript regular expression literals.

#![no_std]

use core::convert::Infallible;
use core::num::NonZeroUsize;
use core::pin::pin;

use jillclimb_parse_core::ParseError;
use jillclimb_policy::{Budget, Fault, Host, Resource, Stop};
use jillclimb_regexp::{Error, capacity, parse_literal};
use jillclimb_syntax::{Kind, Node};

pub use jillclimb_regexp_host::{PatternHost, PatternSlot};

/// Keep the scratch requirement with the immutable inputs that established it.
struct Patterns<'a> {
    source: &'a str,
    nodes: &'a [Node],
    slots: NonZeroUsize,
}

impl<'a> Patterns<'a> {
    fn new<H>(
        host: &H,
        budget: &mut Budget,
        source: &'a str,
        nodes: &'a [Node],
    ) -> Result<Option<Self>, Fault<Infallible>>
    where
        H: Host,
    {
        budget.poll(host).map_err(Stop::fault)?;
        let mut count = 0;
        for node in nodes {
            budget
                .spend(host, Resource::ParseWork, 1)
                .map_err(Stop::fault)?;
            if node.kind == Kind::RegExp {
                let text = node.token.text(source).ok_or(Fault::InvalidState)?;
                count = count.max(capacity(text.len()).ok_or(Fault::Overflow)?);
            }
        }
        let Some(slots) = NonZeroUsize::new(count) else {
            return Ok(None);
        };
        budget
            .spend(host, Resource::ParseWork, count)
            .map_err(Stop::fault)?;
        Ok(Some(Self {
            source,
            nodes,
            slots,
        }))
    }

    /// Return the first syntax error offset separately from terminal faults.
    fn check<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        slots: &mut [PatternSlot],
    ) -> Result<Option<usize>, Fault<Infallible>>
    where
        H: Host,
    {
        budget.poll(host).map_err(Stop::fault)?;
        if slots.len() != self.slots.get() {
            return Err(Fault::Capacity);
        }
        for node in self.nodes {
            budget
                .spend(host, Resource::ParseWork, 1)
                .map_err(Stop::fault)?;
            if node.kind != Kind::RegExp {
                continue;
            }
            let text = node.token.text(self.source).ok_or(Fault::InvalidState)?;
            let offset = usize::try_from(node.token.start).map_err(|_| Fault::Overflow)?;
            if let Err(error) =
                parse_literal(text, slots, || budget.spend(host, Resource::ParseWork, 1))
            {
                let fault = match error {
                    Error::Syntax | Error::InvalidBackreference => return Ok(Some(offset)),
                    Error::Work(stop) => stop.fault(),
                    Error::Capacity => Fault::Capacity,
                    Error::Overflow => Fault::Overflow,
                    Error::InvalidState => Fault::InvalidState,
                    Error::Unsupported => Fault::Unsupported,
                };
                return Err(fault);
            }
        }
        Ok(None)
    }
}

/// Check every pattern, even in unreachable code. Reuse one reservation
/// sized for the longest token, and request no storage for scripts without
/// regular expression literals.
pub async fn check<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    nodes: &[Node],
) -> Result<(), ParseError<H::Error>>
where
    H: PatternHost,
{
    let Some(patterns) = Patterns::new(host, budget, source, nodes).map_err(Fault::widen)? else {
        return Ok(());
    };
    let count = patterns.slots.get();
    let (mut storage, mut reservation) =
        pin!(budget.storage(host, count, || host.regexp_pattern(count))).await?;
    let result = patterns.check(host, &mut reservation, storage.as_mut());
    // Releasing host storage can signal cancellation, even after a syntax error.
    drop(storage);
    drop(reservation);
    let offset = result.map_err(Fault::widen)?;
    budget.check(host)?;
    match offset {
        Some(offset) => Err(ParseError::Syntax(offset)),
        None => Ok(()),
    }
}
