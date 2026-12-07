//! Async heap brands. Requests and handler linkage are rebuilt by
//! the job reader. No private queue indices enter the guest stream.
#![forbid(unsafe_code)]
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
        out.u8(41)?;
        return out.u8(match state {
            AsyncGenerator::SuspendedStart => 0,
            AsyncGenerator::SuspendedYield => 1,
            AsyncGenerator::Completed => 2,
            AsyncGenerator::Executing(_) => 3,
            AsyncGenerator::Draining(_) => 4,
        });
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
    out.u8(42)?;
    out.flag(rejected)?;
    out.u32(source.index())?;
    out.u32(peer.index())?;
    if !rejected {
        out.flag(output.is_some())?;
        if let Some(pair) = output {
            out.u32(pair.resolve.index())?;
            out.u32(pair.reject.index())?;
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
        41 => ObjectKind::AsyncGenerator(match input.u8()? {
            0 => AsyncGenerator::SuspendedStart,
            1 => AsyncGenerator::SuspendedYield,
            2 => AsyncGenerator::Completed,
            3 => AsyncGenerator::Executing(Requests::EMPTY),
            4 => AsyncGenerator::Draining(Requests::EMPTY),
            _ => return Err(SnapshotError::Invalid),
        }),
        42 => {
            let rejected = input.flag()?;
            let source = ObjectId::new(input.u32()?);
            let peer = ObjectId::new(input.u32()?);
            let output = if !rejected && input.flag()? {
                Some(Callbacks {
                    resolve: ObjectId::new(input.u32()?),
                    reject: ObjectId::new(input.u32()?),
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
