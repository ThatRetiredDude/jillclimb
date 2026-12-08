//! Associate each suspended frame with its heap owner and logical operation.
#![no_std]

use jillclimb_activation_site::{Site, site};
use jillclimb_heap::{AsyncGenerator, GeneratorState, Heap, HeapHost, ObjectKind};
use jillclimb_jobs::{JobHost, Jobs, Requests, Resumption};
use jillclimb_policy::Fault;
use jillclimb_programs::{ProgramHost, Programs};
use jillclimb_value::ObjectId;
use jillclimb_vm_call::Activation;

/// A waiting generator has two identities. Its await handler owns the
/// frame, and the generator owns the requests. Check both populations
/// against the trusted count, even if the stream has no frame section.
/// The frame reader separately rejects duplicate identities.
pub struct Coverage {
    holders: usize,
    operations: usize,
}

impl Coverage {
    pub const fn new(frames: usize) -> Self {
        Self {
            holders: frames,
            operations: frames,
        }
    }

    pub fn claim(mut self, kind: ObjectKind) -> Option<Self> {
        if matches!(kind, ObjectKind::Await { linked: false, .. }) {
            return None;
        }
        if matches!(
            kind,
            ObjectKind::Generator(GeneratorState::SuspendedStart | GeneratorState::SuspendedYield)
                | ObjectKind::AsyncGenerator(
                    AsyncGenerator::SuspendedStart | AsyncGenerator::SuspendedYield
                )
        ) {
            self.holders = self.holders.checked_sub(1)?;
            self.operations = self.operations.checked_sub(1)?;
        } else if let ObjectKind::Await {
            rejected: false,
            output,
            ..
        } = kind
        {
            self.holders = self.holders.checked_sub(1)?;
            if output.is_some() {
                self.operations = self.operations.checked_sub(1)?;
            }
        } else if matches!(
            kind,
            ObjectKind::AsyncGenerator(AsyncGenerator::Executing(_) | AsyncGenerator::Draining(_))
        ) {
            self.operations = self.operations.checked_sub(1)?;
        }
        Some(self)
    }

    pub const fn complete(self) -> bool {
        self.holders == 0 && self.operations == 0
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Role {
    Generator,
    AsyncGenerator,
    Function,
    Module,
    Executing(ObjectId),
    Draining(ObjectId),
    Array,
}

impl Role {
    /// Derive the role independently of the wire tag. No consumer register
    /// or new constructor target can survive in a suspended activation.
    pub fn derive<H>(
        heap: &Heap<H>,
        programs: &Programs<H>,
        jobs: &Jobs<H>,
        holder: ObjectId,
        context: &Activation,
        registers: usize,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost + ProgramHost + JobHost,
    {
        let kind = heap.object_at(holder.index())?.ok_or(Fault::InvalidState)?;
        let awaiting = matches!(
            kind, ObjectKind::Await { rejected: false, linked: true, output, .. }
            if output == context.callbacks()
        );
        let Activation::Guest(cursor) = context else {
            if !awaiting || registers != 0 {
                return Err(Fault::InvalidState);
            }
            if let Activation::Native(native) = context
                && native.realm() != heap.await_realm(holder)?
            {
                return Err(Fault::InvalidState);
            }
            if let Activation::Native(native) = context
                && native.disposing()
            {
                // TODO(anp) Add an explicit successor to the suspension
                // schema before exporting an asynchronous disposal cursor.
                return Err(Fault::Unsupported);
            }
            if context.callbacks().is_some() {
                return Ok(Self::Array);
            }
            let id = generator(context).ok_or(Fault::InvalidState)?;
            let ObjectKind::AsyncGenerator(AsyncGenerator::Draining(queue)) = heap.kind(id)? else {
                return Err(Fault::InvalidState);
            };
            if !returning(jobs, id, holder, queue)? {
                return Err(Fault::InvalidState);
            }
            return Ok(Self::Draining(id));
        };

        let here = site(heap, programs, *cursor, registers)?;
        // A module runs only in the primary realm and has no callee.
        // Functions allocate their generator or promise after the callee.
        let result = origin(heap, context)?;
        let realm = match (cursor.function, cursor.callee) {
            (Some(_), Some(callee)) if callee.index() < result.index() => heap.realm_of(callee)?,
            (None, None) if cursor.async_body.is_some() => jillclimb_value::RealmId::PRIMARY,
            _ => return Err(Fault::InvalidState),
        };
        if cursor.resumer.is_some()
            || cursor.destination.is_some()
            || realm != heap.realm_of(result)?
            || (awaiting && heap.await_realm(holder)? != realm)
        {
            return Err(Fault::InvalidState);
        }
        if let Some(body) = cursor.async_body {
            if awaiting
                && body.promise.is_none()
                && cursor.generator.is_none()
                && matches!(
                    here,
                    Site::Await {
                        generator: false,
                        ..
                    }
                )
            {
                return if cursor.function.is_some() {
                    Ok(Self::Function)
                } else {
                    Ok(Self::Module)
                };
            }
            return Err(Fault::InvalidState);
        }
        let id = cursor.generator.ok_or(Fault::InvalidState)?;
        if awaiting {
            let ObjectKind::AsyncGenerator(AsyncGenerator::Executing(queue)) = heap.kind(id)?
            else {
                return Err(Fault::InvalidState);
            };
            let returns = returning(jobs, id, holder, queue)?;
            here.generator_await(returns).ok_or(Fault::InvalidState)?;
            return Ok(Self::Executing(id));
        }
        if holder != id {
            return Err(Fault::InvalidState);
        }
        if let ObjectKind::Generator(state) = kind
            && here.sync_resume(state).is_some()
        {
            return Ok(Self::Generator);
        }
        if matches!(
            (kind, here),
            (
                ObjectKind::AsyncGenerator(AsyncGenerator::SuspendedStart),
                Site::Start { asynchronous: true }
            ) | (
                ObjectKind::AsyncGenerator(AsyncGenerator::SuspendedYield),
                Site::Yield {
                    asynchronous: true,
                    ..
                }
            )
        ) {
            return Ok(Self::AsyncGenerator);
        }
        Err(Fault::InvalidState)
    }
}

pub const fn generator(context: &Activation) -> Option<ObjectId> {
    match context {
        Activation::Guest(cursor) => cursor.generator,
        Activation::Native(native) => native.draining(),
    }
}

/// Original arguments predate the generator or output promise, including
/// after later awaits replace the physical owner of a frame.
pub fn origin<H>(heap: &Heap<H>, context: &Activation) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Some(owner) = generator(context) {
        return Ok(owner);
    }
    let callbacks = context.callbacks().ok_or(Fault::InvalidState)?;
    Ok(heap.original_pair(callbacks)?.promise())
}

fn returning<H>(
    jobs: &Jobs<H>,
    id: ObjectId,
    holder: ObjectId,
    queue: Requests,
) -> Result<bool, Fault<H::Error>>
where
    H: JobHost,
{
    // The front request initiated this await. Its callback pair and the
    // generator therefore both predate the handler that owns the frame.
    let request = jobs.first_request(id, queue)?.ok_or(Fault::InvalidState)?;
    if id.index() >= holder.index() || request.callbacks.reject.index() >= holder.index() {
        return Err(Fault::InvalidState);
    }
    Ok(matches!(request.completion, Resumption::Return(_)))
}
