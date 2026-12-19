//! Async heap brands. Requests and handler linkage are rebuilt by
//! the job reader. No private queue indices enter the guest stream.
#![no_std]

use jillclimb_jobs::Callbacks;
use jillclimb_object_kind::{AsyncGenerator, AwaitHandler, ObjectKind};
use jillclimb_policy::{Fault, Host};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::ObjectId;

pub fn write<H, W, Q>(
    out: &mut Encoder<'_, H, W>,
    kind: ObjectKind<Q>,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    Q: Copy,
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
        handler,
        linked: true,
    } = kind
    else {
        return Err(Fault::InvalidState.into());
    };
    out.named_u8("kind", 42)?;
    out.named_flag("rejected", matches!(handler, AwaitHandler::Reject { .. }))?;
    out.named_u32("source_id", source.index())?;
    match handler {
        AwaitHandler::Reject { owner } => out.named_u32("peer_id", owner.index())?,
        AwaitHandler::Fulfill { reject, output } => {
            out.named_u32("peer_id", reject.index())?;
            out.named_flag("has_output", output.is_some())?;
            if let Some(pair) = output {
                out.named_u32("resolve_id", pair.resolve.index())?;
                out.named_u32("reject_id", pair.reject.index())?;
            }
        }
    }
    Ok(())
}

pub fn read<H, R, Q>(
    input: &mut Decoder<'_, H, R>,
    tag: u8,
) -> Result<ObjectKind<Q>, SnapshotError<H::Error, R::Error>>
where
    Q: Default,
    H: Host,
    R: Reader,
{
    let kind = match tag {
        41 => ObjectKind::AsyncGenerator(match input.named_u8("async_generator_state")? {
            0 => AsyncGenerator::SuspendedStart,
            1 => AsyncGenerator::SuspendedYield,
            2 => AsyncGenerator::Completed,
            3 => AsyncGenerator::Executing(Q::default()),
            4 => AsyncGenerator::Draining(Q::default()),
            _ => return Err(SnapshotError::Invalid),
        }),
        42 => {
            let rejected = input.named_flag("rejected")?;
            let source = ObjectId::new(input.named_u32("source_id")?);
            let peer = ObjectId::new(input.named_u32("peer_id")?);
            let handler = if rejected {
                AwaitHandler::Reject { owner: peer }
            } else {
                let output = if input.named_flag("has_output")? {
                    Some(Callbacks {
                        resolve: ObjectId::new(input.named_u32("resolve_id")?),
                        reject: ObjectId::new(input.named_u32("reject_id")?),
                    })
                } else {
                    None
                };
                AwaitHandler::Fulfill {
                    reject: peer,
                    output,
                }
            };
            ObjectKind::Await {
                source,
                handler,
                linked: false,
            }
        }
        _ => return Err(SnapshotError::Invalid),
    };
    Ok(kind)
}
