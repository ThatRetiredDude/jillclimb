//! Static semantics of ECMAScript regular expression literals.

#![no_std]

use core::convert::Infallible;
use core::pin::pin;

use jillclimb_parse_core::ParseError;
use jillclimb_policy::{Budget, Cancellation, Fault, Resource, Stop};
use jillclimb_regexp::{Error, Syntax, parse_literal_in};
use jillclimb_regexp_host::PatternExtent;
use jillclimb_syntax::{Kind, Node};
use jillclimb_utf16::SourceText;

pub use jillclimb_regexp::PatternGrammar;
pub use jillclimb_regexp_host::{PatternAccess, PatternHost, PatternSlot};

/// Keep the scratch requirement with the immutable inputs that established it.
struct Patterns<'a> {
    source: SourceText<'a>,
    nodes: &'a [Node],
    extent: PatternExtent,
}

impl<'a> Patterns<'a> {
    fn new<H>(
        host: &H,
        budget: &mut Budget,
        source: SourceText<'a>,
        nodes: &'a [Node],
    ) -> Result<Option<Self>, Fault<Infallible>>
    where
        H: Cancellation,
    {
        budget.poll(host).map_err(Stop::fault)?;
        let mut extent = None;
        for node in nodes {
            budget
                .spend(host, Resource::ParseWork, 1)
                .map_err(Stop::fault)?;
            if node.kind == Kind::RegExp {
                let text = node
                    .token
                    .text(source.spelling)
                    .ok_or(Fault::InvalidState)?;
                let measured = PatternExtent::for_literal(source.encoding.text(text), || {
                    budget.spend(host, Resource::ParseWork, 1)
                })?;
                extent = extent.max(Some(measured));
            }
        }
        let Some(extent) = extent else {
            return Ok(None);
        };
        budget
            .spend(host, Resource::ParseWork, extent.slots())
            .map_err(Stop::fault)?;
        Ok(Some(Self {
            source,
            nodes,
            extent,
        }))
    }

    /// Return the first syntax error separately from terminal faults.
    fn check<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        slots: &mut [PatternSlot],
        grammar: PatternGrammar,
    ) -> Result<Option<(usize, Syntax)>, Fault<Infallible>>
    where
        H: Cancellation,
    {
        budget.poll(host).map_err(Stop::fault)?;
        let slots = self.extent.view(slots)?;
        for node in self.nodes {
            budget
                .spend(host, Resource::ParseWork, 1)
                .map_err(Stop::fault)?;
            if node.kind != Kind::RegExp {
                continue;
            }
            let text = node
                .token
                .text(self.source.spelling)
                .ok_or(Fault::InvalidState)?;
            let offset = usize::try_from(node.token.start).map_err(|_| Fault::Overflow)?;
            if let Err(error) =
                parse_literal_in(self.source.encoding.text(text), slots, grammar, || {
                    budget.spend(host, Resource::ParseWork, 1)
                })
            {
                let fault = match error {
                    Error::Syntax(cause) => return Ok(Some((offset, cause))),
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
/// sized for the largest pattern, and request no storage for scripts without
/// regular expression literals.
pub fn check<'s, H>(
    host: &H,
    budget: &mut Budget,
    source: impl Into<SourceText<'s>> + Send,
    nodes: &[Node],
) -> impl Future<Output = Result<(), ParseError<H::PatternError>>> + Send
where
    H: PatternAccess,
{
    check_in(host, budget, source, nodes, PatternGrammar::CURRENT)
}

pub async fn check_in<'s, H>(
    host: &H,
    budget: &mut Budget,
    source: impl Into<SourceText<'s>> + Send,
    nodes: &[Node],
    grammar: PatternGrammar,
) -> Result<(), ParseError<H::PatternError>>
where
    H: PatternAccess,
{
    let Some(patterns) = Patterns::new(host, budget, source.into(), nodes).map_err(Fault::widen)?
    else {
        return Ok(());
    };
    let (mut storage, mut reservation) = pin!(patterns.extent.reserve(host, budget)).await?;
    let result = patterns.check(host, &mut reservation, storage.as_mut(), grammar);
    // Releasing host storage can signal cancellation, even after a syntax error.
    drop(storage);
    drop(reservation);
    let syntax = result.map_err(Fault::widen)?;
    budget.poll(host).map_err(Stop::fault)?;
    match syntax {
        Some((offset, cause)) => Err(ParseError::RegExp { offset, cause }),
        None => Ok(()),
    }
}
