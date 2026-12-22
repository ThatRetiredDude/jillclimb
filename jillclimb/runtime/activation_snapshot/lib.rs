//! Link parked frames to their owners, retained code, scopes and heap values.
#![no_std]

use core::num::NonZeroU64;
use core::pin::pin;

use jillclimb_activation_site::{Site, YieldSource, site};
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_bytecode::{FunctionId, Program, Target};
use jillclimb_cursor::{AsyncBody, Cursor, FrameReturn, Origin};
use jillclimb_environment::{EnvironmentArena, ScopeBuffer, ScopeKind};
use jillclimb_gc::{Gc, Space};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_jobs::{Dormant, JobHost, Jobs, Reactions};
use jillclimb_parked_owner::Role;
use jillclimb_parked_registers::{FrameLayout, Registers};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_suspension::{
    ContextReader, FrameTrace, Grouped, ParkedFrames, Saved, Slot, SuspensionAccess,
    SuspensionTrace, Suspensions,
};
use jillclimb_value::{ObjectId, RealmId, Value};
use jillclimb_vm_call::{Activation, Native};

pub use jillclimb_parked_owner::Coverage;

const PREVIOUS_ACTIVATION_WORDS: usize = 29;

pub struct Links<'a, H, B, T = &'a Heap<H>>
where
    B: ScopeBuffer,
    H: HeapHost + ProgramHost + BigIntHost + JobHost,
{
    pub heap: T,
    pub programs: &'a Programs<H>,
    pub environments: &'a EnvironmentArena<B, H::Error>,
    pub integers: &'a BigInts<H>,
    pub jobs: &'a Jobs<H>,
}

impl<'a, H, B> Links<'a, H, B, &'a mut Heap<H>>
where
    B: ScopeBuffer,
    H: HeapHost + ProgramHost + BigIntHost + JobHost,
{
    pub async fn read<R>(
        self,
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Unclaimed<'a, H>, SnapshotError<H::Error, R::Error>>
    where
        H: SuspensionAccess<Activation, StackError = <H as Host>::Error>,
        R: Reader,
    {
        let links = Links {
            jobs: self.jobs,
            heap: &*self.heap,
            programs: self.programs,
            environments: self.environments,
            integers: self.integers,
        };
        let frames = pin!(links.read_frames(host, budget, input)).await?;
        Ok(Unclaimed {
            frames,
            heap: self.heap,
        })
    }
}

impl<'a, H, B> Links<'a, H, B>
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
                    return jillclimb_array_await::write(out, self.heap, native);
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

    /// Prove mobility while the reader and its pending context still
    /// share the same heap lifetime. The caller keeps the future in place.
    fn decode_frames<R>(
        &self,
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
    ) -> impl Future<Output = Result<Suspensions<H, Activation>, SnapshotError<H::Error, R::Error>>> + Send
    where
        H: SuspensionAccess<Activation, StackError = <H as Host>::Error>,
        R: Reader,
    {
        ParkedFrames::read_snapshot(
            host,
            budget,
            input,
            self,
            Activation::disposing,
            |input, _, saved| self.admit_values(input, saved),
        )
    }

    async fn read_frames<R>(
        &self,
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Suspensions<H, Activation>, SnapshotError<H::Error, R::Error>>
    where
        H: SuspensionAccess<Activation, StackError = <H as Host>::Error>,
        R: Reader,
    {
        let result = pin!(self.decode_frames(host, budget, input)).await;
        let mut restored = match result {
            Err(SnapshotError::Fault(Fault::InvalidState)) => return Err(SnapshotError::Invalid),
            other => other?,
        };
        let mut grouped = restored.group_by(
            input,
            |context| jillclimb_parked_owner::generator(context).map(ObjectId::index),
            |context| match context {
                Activation::Guest(cursor) => Some(cursor.base.index()),
                Activation::Native(_) => None,
            },
            |context| match context {
                Activation::Guest(cursor) => cursor.code.map(|code| code.0),
                Activation::Native(_) => None,
            },
        )?;
        let mut at = 0;
        while at < grouped.count() {
            input.check()?;
            let frame = grouped.grouped_entry(at).map_err(Fault::widen)?;
            let Activation::Guest(cursor) = frame.context else {
                // Native continuations sort last and have no guest registers.
                break;
            };
            let id = cursor.code.ok_or(SnapshotError::Invalid)?;
            let code = self.programs.borrowed(id).map_err(SnapshotError::link)?;
            let frames = &mut grouped;
            let next = &mut at;
            let result = pin!(jillclimb_parked_registers::with_layout(
                &code,
                host,
                budget,
                input,
                move |input, layout| { self.check_image(input, id, &layout, frames, next) }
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
        id: CodeId,
        layout: &FrameLayout<'_, &[u8]>,
        frames: &Grouped<'_, Activation, impl AsRef<[Value]>>,
        next: &mut usize,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: SuspensionAccess<Activation, StackError = <H as Host>::Error>,
        R: Reader,
    {
        while *next < frames.count() {
            input.check()?;
            let saved = frames.grouped_entry(*next).map_err(Fault::widen)?;
            let Activation::Guest(cursor) = saved.context else {
                break;
            };
            if cursor.code != Some(id) {
                break;
            }
            self.check_scopes(input, layout, cursor)?;
            let public = jillclimb_parked_registers::public(
                input,
                layout,
                cursor.function,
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
        registers: usize,
    ) -> Result<Pending<'a, H>, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let (role, returns) = match input.named_u8("role")? {
            0 => (Role::Generator, FrameReturn::SuspendedGenerator(owner)),
            1 => (Role::AsyncGenerator, FrameReturn::AsyncGenerator(owner)),
            tag @ (2 | 6) => {
                let callbacks = self
                    .heap
                    .parked_callbacks(owner)
                    .map_err(SnapshotError::link)?;
                (
                    if tag == 2 {
                        Role::Function
                    } else {
                        Role::Module
                    },
                    FrameReturn::Async(AsyncBody {
                        caller: None,
                        callbacks,
                    }),
                )
            }
            3 => {
                let id = ObjectId::new(input.named_u32("generator_id")?);
                (Role::Executing(id), FrameReturn::AsyncGenerator(id))
            }
            4 => {
                let id = ObjectId::new(input.named_u32("generator_id")?);
                let realm = self.heap.await_realm(owner).map_err(SnapshotError::link)?;
                let context = Activation::Native(Native::awaiting_return(realm, id));
                if Role::derive(
                    self.heap,
                    self.programs,
                    self.jobs,
                    owner,
                    &context,
                    registers,
                )? != Role::Draining(id)
                {
                    return Err(SnapshotError::Invalid);
                }
                return Ok(Pending::Draining(realm, id));
            }
            5 => {
                let candidate =
                    jillclimb_array_await::read(input, self.heap, self.programs, owner, registers)?;
                return Ok(Pending::Array(candidate));
            }
            _ => return Err(SnapshotError::Invalid),
        };
        let pc = Target(input.named_u32("pc")?);
        // The module base or function object supplies the code identity.
        // Neither case admits a caller destination or constructor receiver.
        let (callee, function, program, base) =
            if let (Role::Module, FrameReturn::Async(body)) = (role, returns) {
                let base = self
                    .environments
                    .environment(input.named_u32("base_scope")?)?;
                let ScopeKind::Module(module) = self.environments.kind(base)? else {
                    return Err(SnapshotError::Invalid);
                };
                input.check()?;
                self.module_result(module.evaluation().ok_or(SnapshotError::Invalid)?, body)?;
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
            returns,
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
        };
        if Role::derive(
            self.heap,
            self.programs,
            self.jobs,
            owner,
            &Activation::Guest(cursor),
            registers,
        )? != role
        {
            return Err(SnapshotError::Invalid);
        }
        Ok(Pending::Guest(cursor))
    }

    // The private body Promise forwards its only reaction to the explicit
    // module result. Both remain pending while this activation is parked.
    fn module_result(&self, evaluation: ObjectId, body: AsyncBody) -> Result<(), Fault<H::Error>> {
        let output = self.heap.await_callbacks(body.callbacks)?;
        let source = self.heap.original_pair(output)?.promise();
        let ObjectKind::Promise(mut top) = self.heap.kind(evaluation)? else {
            return Err(Fault::InvalidState);
        };
        let ObjectKind::Promise(promise) = self.heap.kind(source)? else {
            return Err(Fault::InvalidState);
        };
        let mut dormant = promise.dormant(self.jobs);
        // A parent waiting for a dependency allocates its result before
        // the body. Otherwise the result follows both body callbacks.
        if (source.index() <= evaluation.index() && output.reject.index() >= evaluation.index())
            || promise.result().is_some()
            || dormant.count()? != 1
        {
            return Err(Fault::InvalidState);
        }
        let Some(Dormant::Reaction {
            promise,
            reactions:
                Reactions::Then {
                    fulfilled: None,
                    rejected: None,
                    capability: callbacks,
                },
        }) = dormant.read()?
        else {
            return Err(Fault::InvalidState);
        };
        let pair = self.heap.original_pair(callbacks)?;
        // Claim a local copy. The live result must still accept this pair.
        if callbacks.resolve.index() <= output.reject.index()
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
                if binding.plain_callee() == Some(callee))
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
        layout: &FrameLayout<'_, &[u8]>,
        cursor: Cursor,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let parameters = layout
            .parameters(cursor.pc, cursor.depth)
            .ok_or(SnapshotError::Invalid)?;
        let (strict, variables) = if let Some(callee) = cursor.callee {
            self.function_scope(parameters, &cursor, layout.code(), callee)?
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

    fn admit_values<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        saved: Saved<'_, Pending<'_, H>>,
    ) -> Result<Activation, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let origin = match &saved.context {
            Pending::Guest(cursor) => {
                jillclimb_parked_owner::origin(self.heap, &Activation::Guest(*cursor))?
            }
            Pending::Draining(_, id) => *id,
            Pending::Array(candidate) => candidate.origin(),
        };
        for &value in saved.arguments {
            input.check()?;
            // Original arguments predate their owner. Registers can point
            // forward, including to the generator itself or a yielded closure.
            if !jillclimb_heap::predates(value, origin) {
                return Err(SnapshotError::Invalid);
            }
            self.guest(value)?;
        }
        let cursor = match saved.context {
            Pending::Guest(cursor) => {
                if cursor.function.is_none() && !saved.arguments.is_empty() {
                    return Err(SnapshotError::Invalid);
                }
                cursor
            }
            Pending::Draining(realm, id) => {
                if !saved.arguments.is_empty() {
                    return Err(SnapshotError::Invalid);
                }
                return Ok(Activation::Native(Native::awaiting_return(realm, id)));
            }
            Pending::Array(candidate) => {
                let native = candidate.admit(saved.arguments, |value| self.guest(value))?;
                return Ok(Activation::Native(native));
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
        Ok(Activation::Guest(cursor))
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

impl<'a, H, B> ContextReader<H, Pending<'a, H>> for Links<'a, H, B>
where
    B: ScopeBuffer,
    H: HeapHost + ProgramHost + BigIntHost + JobHost,
{
    // v26–v34 charged a 232-byte activation, aligned to eight bytes.
    // Keep a spare discriminant without tying old charges to new frames.
    type PreviousContext = [NonZeroU64; PREVIOUS_ACTIVATION_WORDS];

    async fn context<R>(
        &self,
        _host: &H,
        _meter: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        owner: ObjectId,
        registers: usize,
    ) -> Result<Pending<'a, H>, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        self.read_context(input, owner, registers)
    }
}

/// Awaiting validation against the frame's decoded arguments and registers.
enum Pending<'a, H: HeapHost> {
    Guest(Cursor),
    Draining(RealmId, ObjectId),
    Array(jillclimb_array_await::Candidate<'a, H>),
}

/// Register layout alone cannot distinguish two frames that name the same
/// private enumeration or argument token. Keep the table unpublished and
/// the same restore heap exclusively borrowed until every claim succeeds.
pub struct Unclaimed<'a, H>
where
    H: HeapHost + SuspensionAccess<Activation, StackError = <H as Host>::Error>,
{
    frames: Suspensions<H, Activation>,
    heap: &'a mut Heap<H>,
}

impl<H> Unclaimed<'_, H>
where
    H: HeapHost + SuspensionAccess<Activation, StackError = <H as Host>::Error>,
{
    pub fn claim<R>(
        self,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Suspensions<H, Activation>, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        for at in 0..self.frames.len() {
            input.check()?;
            let frame = self.frames.entry(at).map_err(Fault::widen)?;
            for &value in frame.registers {
                input.check()?;
                if let Value::Object(id) = value
                    && !self.heap.claim_parked_token(id)?
                {
                    return Err(SnapshotError::Invalid);
                }
            }
        }
        Ok(self.frames)
    }
}

/// A suspended frame is live through its generator or await handler.
/// An executing async generator and its handler can both lead here.
pub fn gc_roots<'a, V, S>(
    frames: &'a mut ParkedFrames<Activation, V, S>,
    gc: &mut Gc<'_>,
) -> jillclimb_gc::Result<FrameTrace<'a, Activation, V, S>>
where
    V: AsRef<[Value]> + AsMut<[Value]>,
    S: AsRef<[Slot<Activation, V>]> + AsMut<[Slot<Activation, V>]>,
{
    frames.gc_trace(gc, jillclimb_parked_owner::generator)
}

pub fn gc_trace<H>(
    frames: &SuspensionTrace<'_, H, Activation>,
    id: u32,
    programs: &Programs<H>,
    gc: &mut Gc<'_>,
) -> jillclimb_gc::Result
where
    H: ProgramHost + SuspensionAccess<Activation>,
{
    frames.visit(id, gc, |mut saved, gc| {
        gc_activation(
            &mut saved.context,
            Registers::Mark(saved.registers),
            programs,
            gc,
        )
    })
}

fn gc_activation<H>(
    context: &mut Activation,
    registers: Registers<'_>,
    programs: &Programs<H>,
    gc: &mut Gc<'_>,
) -> jillclimb_gc::Result
where
    H: ProgramHost,
{
    match context {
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
    }
}

pub fn gc_compact<H>(
    frames: SuspensionTrace<'_, H, Activation>,
    programs: &Programs<H>,
    gc: &mut Gc<'_>,
    budget: &mut Budget,
) -> jillclimb_gc::Result
where
    H: ProgramHost + SuspensionAccess<Activation>,
{
    frames.compact(gc, budget, |context, registers, gc| {
        gc_activation(context, Registers::Rewrite(registers), programs, gc)
    })
}

/// Trace guest frames and reaction jobs at an instruction boundary.
pub fn gc_stack<H>(
    stack: &mut jillclimb_frames::StackRoots<'_, H, Activation>,
    programs: &Programs<H>,
    root: Option<&Program<&[u8]>>,
    gc: &mut Gc<'_>,
) -> jillclimb_gc::Result
where
    H: ProgramHost + jillclimb_frames::StackHost<Activation>,
{
    stack.visit(|context, args, regs| {
        gc.check()?;
        for value in args {
            gc.check()?;
            *value = gc.value(*value)?;
        }
        let cursor = match context {
            Activation::Guest(cursor) => cursor,
            Activation::Native(native) => {
                if !regs.is_empty() {
                    return Err(Fault::InvalidState);
                }
                return native.gc_reaction(gc);
            }
        };
        let regs = if gc.marking() {
            Registers::Mark(regs)
        } else {
            Registers::Rewrite(regs)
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
    registers: Registers<'_>,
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
    match &mut cursor.returns {
        FrameReturn::Ordinary(_)
        | FrameReturn::Construct(jillclimb_cursor::Receiver::Derived, _) => {}
        FrameReturn::Construct(jillclimb_cursor::Receiver::Base(id), _)
        | FrameReturn::SuspendedGenerator(id)
        | FrameReturn::AsyncGenerator(id) => *id = gc.object(*id)?,
        FrameReturn::Generator(caller) => {
            caller.owner = gc.object(caller.owner)?;
            caller.resumer =
                jillclimb_value::RealmId::new(gc.index(Space::Heap, caller.resumer.index())?);
        }
        FrameReturn::Async(body) => {
            body.callbacks.gc(gc)?;
            if let Some(caller) = &mut body.caller {
                caller.promise = gc.object(caller.promise)?;
            }
        }
    }
    Ok(())
}
