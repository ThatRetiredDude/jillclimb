//! Link parked frames to their owners, retained code, scopes and heap values.
#![no_std]

use core::pin::pin;

use jillclimb_activation_site::{Site, YieldSource, site};
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_bytecode::{FunctionId, Program, Target, VerificationSlot};
use jillclimb_cursor::{AsyncBody, Cursor, Origin};
use jillclimb_environment::{EnvironmentArena, ScopeBuffer, ScopeKind};
use jillclimb_gc::{Gc, Space};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_jobs::{Job, JobHost, Jobs, Reactions};
use jillclimb_parked_owner::Role;
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_suspension::{
    ContextReader, ParkedFrames, Saved, Slot, SuspensionAccess, Suspensions,
};
use jillclimb_value::{ObjectId, Value};
use jillclimb_vm_call::{Activation, Native};

pub use jillclimb_parked_owner::Coverage;

pub struct Links<'a, H, B>
where
    B: ScopeBuffer,
    H: HeapHost + ProgramHost + BigIntHost + JobHost,
{
    pub heap: &'a Heap<H>,
    pub programs: &'a Programs<H>,
    pub environments: &'a EnvironmentArena<B, H::Error>,
    pub integers: &'a BigInts<H>,
    pub jobs: &'a Jobs<H>,
}

impl<H, B> Links<'_, H, B>
where
    B: ScopeBuffer,
    H: HeapHost + ProgramHost + BigIntHost + JobHost,
{
    pub fn write<W, V, S>(
        &self,
        out: &mut Encoder<'_, H, W>,
        frames: &ParkedFrames<Activation, V, S>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
        V: AsRef<[Value]>,
        S: AsRef<[Slot<Activation, V>]>,
    {
        frames.write_snapshot(out, |out, saved| {
            let role = Role::derive(
                self.heap,
                self.programs,
                self.jobs,
                saved.owner,
                &saved.context,
                saved.registers.len(),
            )?;
            match role {
                Role::Generator => out.named_u8("role", 0)?,
                Role::AsyncGenerator => out.named_u8("role", 1)?,
                Role::Function => out.named_u8("role", 2)?,
                Role::Module => {
                    if !saved.arguments.is_empty() {
                        return Err(Fault::InvalidState.into());
                    }
                    out.named_u8("role", 6)?;
                }
                Role::Executing(owner) => {
                    out.named_u8("role", 3)?;
                    out.named_u32("generator_id", owner.index())?;
                }
                Role::Draining(owner) => {
                    if !saved.arguments.is_empty() {
                        return Err(Fault::InvalidState.into());
                    }
                    out.named_u8("role", 4)?;
                    return out.named_u32("generator_id", owner.index());
                }
                Role::Array => {
                    let Activation::Native(native) = &saved.context else {
                        return Err(Fault::InvalidState.into());
                    };
                    out.named_u8("role", 5)?;
                    return jillclimb_array_await::write(out, native);
                }
            }
            let Activation::Guest(cursor) = saved.context else {
                return Err(Fault::InvalidState.into());
            };
            out.named_u32("pc", cursor.pc.0)?;
            if let Some(id) = cursor.callee {
                out.named_u32("callee_id", id.index())?;
            }
            out.named_u32("base_scope", cursor.base.index())?;
            if let Origin::Adapter { replaced } = cursor.origin {
                out.named_flag("has_replaced_caller", replaced.is_some())?;
                if let Some(id) = replaced {
                    out.named_u32("replaced_caller_program_id", id.0)?;
                }
            }
            out.named_u32("current_scope", cursor.current.index())?;
            if role != Role::Module {
                out.named_u32("variable_scope", cursor.variable_scope.index())?;
            }
            out.named_u32("depth", cursor.depth)
        })
    }

    pub async fn read<R>(
        &self,
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Suspensions<H, Activation>, SnapshotError<H::Error, R::Error>>
    where
        H: SuspensionAccess<Activation, StackError = <H as Host>::Error>,
        R: Reader,
    {
        let result = pin!(ParkedFrames::read_snapshot(
            host,
            budget,
            input,
            self,
            |input, _, saved| self.check_values(input, saved),
        ))
        .await;
        let mut restored = match result {
            Err(SnapshotError::Fault(Fault::InvalidState)) => return Err(SnapshotError::Invalid),
            other => other?,
        };
        restored.check_unique(input, |context| {
            jillclimb_parked_owner::generator(context).map(ObjectId::index)
        })?;
        restored.check_unique(input, |context| match context {
            Activation::Guest(cursor) => Some(cursor.base.index()),
            Activation::Native(_) => None,
        })?;
        restored.group_by(input, |context| match context {
            Activation::Guest(cursor) => cursor.code.map(|code| code.0),
            Activation::Native(_) => None,
        })?;
        let mut at = 0;
        while at < restored.len() {
            input.check()?;
            let frame = restored.grouped_entry(at).map_err(Fault::widen)?;
            let Activation::Guest(cursor) = frame.context else {
                // Native continuations sort last and have no guest registers.
                break;
            };
            let id = cursor.code.ok_or(SnapshotError::Invalid)?;
            let code = self.programs.borrowed(id).map_err(SnapshotError::link)?;
            let frames = &mut restored;
            let next = &mut at;
            let image = &code;
            let result = pin!(code.check_snapshot_frames(
                host,
                budget,
                input,
                move |input, layout| { self.check_image(input, image, id, layout, frames, next) }
            ))
            .await;
            match result {
                Err(SnapshotError::Fault(Fault::InvalidState)) => {
                    return Err(SnapshotError::Invalid);
                }
                other => other?,
            }
        }
        Ok(restored)
    }

    // The owner, site and window size are known before reading each
    // window. Now check PC-dependent constraints in program order,
    // while the realm is still unpublished.
    fn check_image<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        image: &Program<&[u8]>,
        id: CodeId,
        layout: &mut [VerificationSlot],
        frames: &Suspensions<H, Activation>,
        next: &mut usize,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: SuspensionAccess<Activation, StackError = <H as Host>::Error>,
        R: Reader,
    {
        jillclimb_parked_registers::prepare(input, image, layout)?;
        while *next < frames.len() {
            input.check()?;
            let saved = frames.grouped_entry(*next).map_err(Fault::widen)?;
            let Activation::Guest(cursor) = saved.context else {
                break;
            };
            if cursor.code != Some(id) {
                break;
            }
            self.check_scopes(input, image, layout, cursor)?;
            let public = jillclimb_parked_registers::public(
                input,
                image,
                cursor.function,
                layout,
                self.heap,
                self.environments,
                &saved,
            )?;
            for &value in public {
                input.check()?;
                self.guest(value)?;
            }
            *next = next.checked_add(1).ok_or(Fault::Overflow)?;
        }
        Ok(())
    }

    fn read_context<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        owner: ObjectId,
    ) -> Result<(Role, Activation), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let (role, generator, async_body) = match input.named_u8("role")? {
            0 => (Role::Generator, Some(owner), None),
            1 => (Role::AsyncGenerator, Some(owner), None),
            tag @ (2 | 6) => {
                let ObjectKind::Await {
                    output: Some(callbacks),
                    ..
                } = self
                    .heap
                    .object_at(owner.index())?
                    .ok_or(SnapshotError::Invalid)?
                else {
                    return Err(SnapshotError::Invalid);
                };
                (
                    if tag == 2 {
                        Role::Function
                    } else {
                        Role::Module
                    },
                    None,
                    Some(AsyncBody {
                        promise: None,
                        callbacks,
                    }),
                )
            }
            3 => {
                let id = ObjectId::new(input.named_u32("generator_id")?);
                (Role::Executing(id), Some(id), None)
            }
            4 => {
                let id = ObjectId::new(input.named_u32("generator_id")?);
                return Ok((
                    Role::Draining(id),
                    Activation::Native(Native::awaiting_return(
                        self.heap.await_realm(owner).map_err(SnapshotError::link)?,
                        id,
                    )),
                ));
            }
            5 => {
                let native = jillclimb_array_await::read(input, self.heap, self.programs)?;
                return Ok((Role::Array, Activation::Native(native)));
            }
            _ => return Err(SnapshotError::Invalid),
        };
        let pc = Target(input.named_u32("pc")?);
        // The module base or function object supplies the code identity.
        // Neither case admits a caller destination or constructor receiver.
        let (callee, function, program, base) = if role == Role::Module {
            let base = self
                .environments
                .environment(input.named_u32("base_scope")?)?;
            let ScopeKind::Module(module) = self.environments.kind(base)? else {
                return Err(SnapshotError::Invalid);
            };
            input.check()?;
            self.module_result(
                module.evaluation().ok_or(SnapshotError::Invalid)?,
                async_body.ok_or(SnapshotError::Invalid)?,
            )?;
            (None, None, module.program(), base)
        } else {
            let callee = ObjectId::new(input.named_u32("callee_id")?);
            let ObjectKind::Function {
                program, function, ..
            } = self.heap.kind(callee)?
            else {
                return Err(SnapshotError::Invalid);
            };
            let base = self
                .environments
                .environment(input.named_u32("base_scope")?)?;
            (Some(callee), Some(FunctionId(function)), program, base)
        };
        let origin = if self
            .programs
            .is_adapter(CodeId(program))
            .map_err(SnapshotError::link)?
        {
            let replaced = if input.named_flag("has_replaced_caller")? {
                let id = CodeId(input.named_u32("replaced_caller_program_id")?);
                if self.programs.is_adapter(id).map_err(SnapshotError::link)? {
                    return Err(SnapshotError::Invalid);
                }
                Some(id)
            } else {
                None
            };
            Origin::Adapter { replaced }
        } else {
            Origin::Defining
        };
        let cursor = Cursor {
            pc,
            origin,
            callee,
            code: Some(CodeId(program)),
            function,
            generator,
            async_body,
            base,
            current: self
                .environments
                .environment(input.named_u32("current_scope")?)?,
            variable_scope: if role == Role::Module {
                base
            } else {
                self.environments
                    .environment(input.named_u32("variable_scope")?)?
            },
            depth: input.named_u32("depth")?,
            ..Cursor::script()
        };
        Ok((role, Activation::Guest(cursor)))
    }

    // The private body Promise forwards its only reaction to the explicit
    // module result. Both remain pending while this activation is parked.
    fn module_result(&self, evaluation: ObjectId, body: AsyncBody) -> Result<(), Fault<H::Error>> {
        let source = self.heap.original_pair(body.callbacks)?.promise();
        let ObjectKind::Promise(mut top) = self.heap.kind(evaluation)? else {
            return Err(Fault::InvalidState);
        };
        let ObjectKind::Promise(promise) = self.heap.kind(source)? else {
            return Err(Fault::InvalidState);
        };
        let mut dormant = promise.dormant();
        // A parent waiting for a dependency allocates its result before
        // the body. Otherwise the result follows both body callbacks.
        if (source.index() <= evaluation.index()
            && body.callbacks.reject.index() >= evaluation.index())
            || promise.result().is_some()
            || dormant.count() != 1
        {
            return Err(Fault::InvalidState);
        }
        let Some(Job::Reaction {
            promise,
            reactions:
                Reactions::Then {
                    fulfilled: None,
                    rejected: None,
                    capability: callbacks,
                },
        }) = dormant.next(self.jobs)?
        else {
            return Err(Fault::InvalidState);
        };
        let pair = self.heap.original_pair(callbacks)?;
        // Claim a local copy. The live result must still accept this pair.
        if callbacks.resolve.index() <= body.callbacks.reject.index()
            || promise != source
            || pair.promise() != evaluation
            || !top.claim(pair)
        {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    fn function_scope<E>(
        &self,
        parameters: bool,
        cursor: &Cursor,
        code: &Program<&[u8]>,
        callee: ObjectId,
    ) -> Result<(bool, u32), SnapshotError<H::Error, E>> {
        let ObjectKind::Function {
            function,
            environment,
            ..
        } = self.heap.kind(callee)?
        else {
            return Err(SnapshotError::Invalid);
        };
        let meta = code
            .function(FunctionId(function))
            .ok_or(SnapshotError::Invalid)?;
        let scopes = self.environments;
        let base = scopes.kind(cursor.base)?;
        let matches = if meta.kind.is_arrow() {
            matches!(base, ScopeKind::Lexical)
        } else {
            matches!(base, ScopeKind::Function(binding)
                if binding.callee == Some(callee) && binding.new_target.is_none())
        };
        if !matches
            || scopes
                .outer(cursor.base)?
                .ok_or(SnapshotError::Invalid)?
                .index()
                != environment
        {
            return Err(SnapshotError::Invalid);
        }
        // Parameter expressions put the variable environment inside the base.
        // Sloppy functions also have a separate parameter environment.
        let variables = match (parameters, meta.strict) {
            (false, _) => 0,
            (true, true) => 1,
            (true, false) => 2,
        };
        Ok((meta.strict, variables))
    }

    fn check_scopes<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        code: &Program<&[u8]>,
        layout: &[VerificationSlot],
        cursor: Cursor,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let at = usize::try_from(cursor.pc.0).map_err(|_| SnapshotError::Invalid)?;
        let slot = layout.get(at).ok_or(SnapshotError::Invalid)?;
        if slot.depth() != Some(cursor.depth) {
            return Err(SnapshotError::Invalid);
        }
        let (strict, variables) = if let Some(callee) = cursor.callee {
            self.function_scope(slot.has_parameters(), &cursor, code, callee)?
        } else {
            // read_context derived this strict module from its base.
            (true, 0)
        };
        if cursor.depth < variables {
            return Err(SnapshotError::Invalid);
        }
        let scopes = self.environments;
        let mut scope = cursor.current;
        for depth in (1..=cursor.depth).rev() {
            input.check()?;
            let kind = scopes.kind(scope)?;
            if kind.is_activation()
                || (strict && matches!(kind, ScopeKind::With(_)))
                || (depth <= variables && !matches!(kind, ScopeKind::Lexical))
                || (depth == variables && cursor.variable_scope != scope)
            {
                return Err(SnapshotError::Invalid);
            }
            scope = scopes.outer(scope)?.ok_or(SnapshotError::Invalid)?;
        }
        if scope != cursor.base || (variables == 0 && cursor.variable_scope != scope) {
            return Err(SnapshotError::Invalid);
        }
        Ok(())
    }

    fn check_values<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        saved: &Saved<'_, Activation>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let origin = jillclimb_parked_owner::origin(self.heap, &saved.context)?;
        for &value in saved.arguments {
            input.check()?;
            // Original arguments predate their owner. Registers can point
            // forward, including to the generator itself or a yielded closure.
            if !jillclimb_heap::predates(value, origin) {
                return Err(SnapshotError::Invalid);
            }
            self.guest(value)?;
        }
        let cursor = match &saved.context {
            Activation::Guest(cursor) => {
                if cursor.function.is_none() && !saved.arguments.is_empty() {
                    return Err(SnapshotError::Invalid);
                }
                *cursor
            }
            Activation::Native(native) => {
                if native.draining().is_some() {
                    if !saved.arguments.is_empty() {
                        return Err(SnapshotError::Invalid);
                    }
                } else {
                    let output = jillclimb_array_await::check(
                        self.heap,
                        saved.owner,
                        native,
                        saved.arguments,
                        |value| self.guest(value),
                    )?;
                    if saved.context.callbacks() != Some(output) {
                        return Err(SnapshotError::Invalid);
                    }
                }
                return Ok(());
            }
        };
        if let Site::Yield {
            src: YieldSource::IteratorResult(src),
            ..
        } = site(self.heap, self.programs, cursor, saved.registers.len())?
        {
            let index = usize::try_from(src.0).map_err(|_| SnapshotError::Invalid)?;
            let Some(&Value::Object(id)) = saved.registers.get(index) else {
                return Err(SnapshotError::Invalid);
            };
            self.heap.kind(id)?;
        }
        Ok(())
    }

    fn guest(&self, value: Value) -> Result<(), Fault<H::Error>> {
        if let Value::BigInt(id) = value
            && !self.integers.contains(id)
        {
            return Err(Fault::InvalidState);
        }
        self.heap.check_value(value)
    }
}

impl<H, B> ContextReader<H, Activation> for Links<'_, H, B>
where
    B: ScopeBuffer,
    H: HeapHost + ProgramHost + BigIntHost + JobHost,
{
    async fn context<R>(
        &self,
        _host: &H,
        _meter: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        owner: ObjectId,
        registers: usize,
    ) -> Result<Activation, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let (role, context) = self.read_context(input, owner)?;
        if Role::derive(
            self.heap,
            self.programs,
            self.jobs,
            owner,
            &context,
            registers,
        )? != role
        {
            return Err(SnapshotError::Invalid);
        }
        Ok(context)
    }
}

/// A suspended frame is live through its generator or await handler.
/// An executing async generator and its handler can both lead here.
pub fn gc_roots<V, S>(
    frames: &ParkedFrames<Activation, V, S>,
    gc: &mut Gc<'_>,
) -> jillclimb_gc::Result
where
    V: AsRef<[Value]>,
    S: AsRef<[Slot<Activation, V>]>,
{
    for i in 0..frames.len() {
        gc.check()?;
        let frame = frames.entry(i)?;
        let id = u32::try_from(i).map_err(|_| Fault::Overflow)?;
        gc.link(Space::Heap, frame.owner.index(), Space::Suspension, id)?;
        if let Some(other) = jillclimb_parked_owner::generator(&frame.context)
            && other != frame.owner
        {
            gc.link(Space::Heap, other.index(), Space::Suspension, id)?;
        }
    }
    Ok(())
}

pub fn gc_trace<H>(
    frames: &mut Suspensions<H, Activation>,
    id: u32,
    programs: &Programs<H>,
    gc: &mut Gc<'_>,
) -> jillclimb_gc::Result
where
    H: ProgramHost + SuspensionAccess<Activation>,
{
    frames.gc_frame(id, gc, |context, registers, gc| match context {
        Activation::Guest(cursor) => {
            let image = programs.gc_borrowed(cursor.code.ok_or(Fault::InvalidState)?)?;
            gc_guest(cursor, registers, &image, gc)
        }
        Activation::Native(native) => {
            let realm =
                jillclimb_value::RealmId::new(gc.index(Space::Heap, native.realm().index())?);
            if let Some(owner) = native.draining() {
                *native = Native::awaiting_return(realm, gc.object(owner)?);
                Ok(())
            } else {
                jillclimb_array_await::gc_native(native, realm, gc)
            }
        }
    })
}

pub fn gc_compact<H>(
    frames: &mut Suspensions<H, Activation>,
    programs: &Programs<H>,
    gc: &mut Gc<'_>,
    budget: &mut Budget,
) -> jillclimb_gc::Result
where
    H: ProgramHost + SuspensionAccess<Activation>,
{
    for i in 0..frames.len() {
        gc.check()?;
        let id = u32::try_from(i).map_err(|_| Fault::Overflow)?;
        if gc.mapped(Space::Suspension, id)?.is_some() {
            gc_trace(frames, id, programs, gc)?;
        }
    }
    frames.gc_compact(gc, budget)
}

/// Only collect at a guest instruction boundary with no native callers.
pub fn gc_stack<H>(
    stack: &mut jillclimb_frames::Stack<'_, H, Activation>,
    programs: &Programs<H>,
    root: Option<&Program<&[u8]>>,
    gc: &mut Gc<'_>,
) -> jillclimb_gc::Result
where
    H: ProgramHost + jillclimb_frames::StackHost<Activation>,
{
    stack.gc_frames(|context, args, regs| {
        gc.check()?;
        for value in args {
            gc.check()?;
            *value = gc.value(*value)?;
        }
        let Activation::Guest(cursor) = context else {
            return Err(Fault::Unsupported);
        };
        if let Some(code) = cursor.code {
            let image = programs.gc_borrowed(code)?;
            gc_guest(cursor, regs, &image, gc)
        } else {
            gc_guest(cursor, regs, root.ok_or(Fault::InvalidState)?, gc)
        }
    })
}

fn gc_guest(
    cursor: &mut Cursor,
    registers: &mut [Value],
    image: &Program<&[u8]>,
    gc: &mut Gc<'_>,
) -> jillclimb_gc::Result {
    jillclimb_parked_registers::gc_registers(image, cursor.function, registers, gc)?;
    cursor.base.gc(gc)?;
    cursor.current.gc(gc)?;
    cursor.variable_scope.gc(gc)?;
    if let Some(id) = &mut cursor.code {
        id.0 = gc.index(Space::Program, id.0)?;
    }
    if let Origin::Adapter { replaced: Some(id) } = &mut cursor.origin {
        id.0 = gc.index(Space::Program, id.0)?;
    }
    if let Some(id) = &mut cursor.callee {
        *id = gc.object(*id)?;
    }
    if let Some(id) = &mut cursor.generator {
        *id = gc.object(*id)?;
    }
    if let Some(jillclimb_cursor::Receiver::Base(id)) = &mut cursor.construct {
        *id = gc.object(*id)?;
    }
    if let Some(id) = &mut cursor.resumer {
        *id = jillclimb_value::RealmId::new(gc.index(Space::Heap, id.index())?);
    }
    if let Some(body) = &mut cursor.async_body {
        body.callbacks.gc(gc)?;
        if let Some(id) = &mut body.promise {
            *id = gc.object(*id)?;
        }
    }
    Ok(())
}
