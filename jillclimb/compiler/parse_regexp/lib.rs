//! Static semantics of ECMAScript regular expression literals.

#![no_std]

use jillclimb_parse_core::ParseError;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_regexp::{Error, capacity, parse_literal};
use jillclimb_syntax::{Kind, Node};

pub use jillclimb_regexp_host::{PatternHost, PatternSlot};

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
    budget.check(host)?;
    let mut count = 0;
    for node in nodes {
        budget.charge(host, Resource::ParseWork, 1)?;
        if node.kind == Kind::RegExp {
            let text = node.token.text(source).ok_or(Fault::InvalidState)?;
            count = count.max(capacity(text.len()).ok_or(Fault::Overflow)?);
        }
    }
    if count == 0 {
        return Ok(());
    }
    budget.charge(host, Resource::ParseWork, count)?;
    let (mut storage, mut reservation) = budget
        .storage(host, count, || host.regexp_pattern(count))
        .await?;
    let slots = storage.as_mut();
    reservation.check(host)?;
    if slots.len() != count {
        return Err(Fault::Capacity.into());
    }
    let mut syntax = None;
    for node in nodes {
        reservation.charge(host, Resource::ParseWork, 1)?;
        if node.kind == Kind::RegExp {
            let text = node.token.text(source).ok_or(Fault::InvalidState)?;
            let offset = usize::try_from(node.token.start).map_err(|_| Fault::Overflow)?;
            let parsed = parse_literal(text, slots, || {
                reservation.charge(host, Resource::ParseWork, 1)
            });
            if let Err(error) = parsed {
                let fault = match error {
                    Error::Syntax | Error::InvalidBackreference => {
                        syntax = Some(offset);
                        break;
                    }
                    Error::Work(fault) => fault,
                    Error::Capacity => Fault::Capacity,
                    Error::Overflow => Fault::Overflow,
                    Error::InvalidState => Fault::InvalidState,
                    Error::Unsupported => Fault::Unsupported,
                };
                return Err(ParseError::Fault(fault));
            }
        }
    }
    // Releasing host storage can signal cancellation, even after a syntax error.
    drop(storage);
    drop(reservation);
    budget.check(host)?;
    match syntax {
        Some(offset) => Err(ParseError::Syntax(offset)),
        None => Ok(()),
    }
}
