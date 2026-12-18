//! Async heap brands. Requests and handler linkage are rebuilt by
//! the job reader. No private queue indices enter the guest stream.
#![no_std]

use jillclimb_jobs::{Callbacks, Requests};
use jillclimb_object_kind::{AsyncGenerator, ObjectKind};
use jillclimb_policy::{Fault, Host};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::ObjectId;

pub fn write<H, W>(
    out: &mut Encoder<'_, H, W>,
    kind: ObjectKind,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    if let ObjectKind::AsyncGenerator(state) = kind {
        // Only the jobs section contains requests. The queue links
        // never cross the codec boundary.
        out.named_u8("kind", 41)?;
        return out.named_u8(
            "async_generator_state",
            match state {
                AsyncGenerator::SuspendedStart => 0,
                AsyncGenerator::SuspendedYield => 1,
                AsyncGenerator::Completed => 2,
                AsyncGenerator::Executing(_) => 3,
                AsyncGenerator::Draining(_) => 4,
            },
        );
    }
    let ObjectKind::Await {
        source,
        peer,
        rejected,
        linked,
        output,
    } = kind
    else {
        return Err(Fault::InvalidState.into());
    };
    if !linked || (rejected && output.is_some()) {
        return Err(Fault::InvalidState.into());
    }
    out.named_u8("kind", 42)?;
    out.named_flag("rejected", rejected)?;
    out.named_u32("source_id", source.index())?;
    out.named_u32("peer_id", peer.index())?;
    if !rejected {
        out.named_flag("has_output", output.is_some())?;
        if let Some(pair) = output {
            out.named_u32("resolve_id", pair.resolve.index())?;
            out.named_u32("reject_id", pair.reject.index())?;
        }
    }
    Ok(())
}

pub fn read<H, R>(
    input: &mut Decoder<'_, H, R>,
    tag: u8,
) -> Result<ObjectKind, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let kind = match tag {
        41 => ObjectKind::AsyncGenerator(match input.named_u8("async_generator_state")? {
            0 => AsyncGenerator::SuspendedStart,
            1 => AsyncGenerator::SuspendedYield,
            2 => AsyncGenerator::Completed,
            3 => AsyncGenerator::Executing(Requests::EMPTY),
            4 => AsyncGenerator::Draining(Requests::EMPTY),
            _ => return Err(SnapshotError::Invalid),
        }),
        42 => {
            let rejected = input.named_flag("rejected")?;
            let source = ObjectId::new(input.named_u32("source_id")?);
            let peer = ObjectId::new(input.named_u32("peer_id")?);
            let output = if !rejected && input.named_flag("has_output")? {
                Some(Callbacks {
                    resolve: ObjectId::new(input.named_u32("resolve_id")?),
                    reject: ObjectId::new(input.named_u32("reject_id")?),
                })
            } else {
                None
            };
            ObjectKind::Await {
                source,
                peer,
                rejected,
                linked: false,
                output,
            }
        }
        _ => return Err(SnapshotError::Invalid),
    };
    Ok(kind)
}
