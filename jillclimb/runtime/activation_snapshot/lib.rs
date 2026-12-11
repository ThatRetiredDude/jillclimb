//! Link parked frames to their owners, retained code, scopes and heap values.
#![no_std]

use core::pin::pin;

use jillclimb_activation_site::{Site, YieldSource, site};
use jillclimb_bigint_store::{BigIntHost, BigInts};
use jillclimb_bytecode::{FunctionId, Instruction, Program, Target};
use jillclimb_cursor::{AsyncBody, Cursor};
use jillclimb_environment::{EnvironmentArena, ScopeBuffer, ScopeKind};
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
                Role::Generator => out.u8(0)?,
                Role::AsyncGenerator => out.u8(1)?,
                Role::Function => out.u8(2)?,
                Role::Module => {
                    if !saved.arguments.is_empty() {
                        return Err(Fault::InvalidState.into());
                    }
                    out.u8(6)?;
                }
                Role::Executing(owner) => {
                    out.u8(3)?;
                    out.u32(owner.index())?;
                }
                Role::Draining(owner) => {
                    if !saved.arguments.is_empty() {
                        return Err(Fault::InvalidState.into());
                    }
                    out.u8(4)?;
                    return out.u32(owner.index());
                }
                Role::Array => {
                    let Activation::Native(native) = &saved.context else {
                        return Err(Fault::InvalidState.into());
                    };
                    out.u8(5)?;
                    return jillclimb_array_await::write(out, native);
                }
            }
            let Activation::Guest(cursor) = saved.context else {
                return Err(Fault::InvalidState.into());
            };
            out.u32(cursor.pc.0)?;
            if let Some(id) = cursor.callee {
                out.u32(id.index())?;
            }
            out.u32(cursor.base.index())?;
            out.u32(cursor.current.index())?;
            if role != Role::Module {
                out.u32(cursor.variable_scope.index())?;
            }
            out.u32(cursor.depth)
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
            |input, earlier, saved| self.check_values(input, earlier, saved),
        ))
        .await;
        match result {
            Err(SnapshotError::Fault(Fault::InvalidState)) => Err(SnapshotError::Invalid),
            other => other,
        }
    }

    fn read_context<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        owner: ObjectId,
    ) -> Result<(Role, Activation), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let (role, generator, async_body) = match input.u8()? {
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
                let id = ObjectId::new(input.u32()?);
                (Role::Executing(id), Some(id), None)
            }
            4 => {
                let id = ObjectId::new(input.u32()?);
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
        let pc = Target(input.u32()?);
        // The module base or function object supplies the code identity.
        // Neither case admits a caller destination or constructor receiver.
        let (callee, function, program, base) = if role == Role::Module {
            let base = self.environments.environment(input.u32()?)?;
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
            let callee = ObjectId::new(input.u32()?);
            let ObjectKind::Function {
                program, function, ..
            } = self.heap.kind(callee)?
            else {
                return Err(SnapshotError::Invalid);
            };
            let base = self.environments.environment(input.u32()?)?;
            (Some(callee), Some(FunctionId(function)), program, base)
        };
        let cursor = Cursor {
            pc,
            callee,
            code: Some(CodeId(program)),
            function,
            generator,
            async_body,
            base,
            current: self.environments.environment(input.u32()?)?,
            variable_scope: if role == Role::Module {
                base
            } else {
                self.environments.environment(input.u32()?)?
            },
            depth: input.u32()?,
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
                Reactions {
                    fulfilled: None,
                    rejected: None,
                    capability: Some(callbacks),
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

    fn function_scope<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        cursor: &Cursor,
        code: &Program<&[u8]>,
        callee: ObjectId,
    ) -> Result<(bool, u32), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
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
        let mut variables = 0;
        for pc in meta.entry.0..cursor.pc.0 {
            input.check()?;
            if let Instruction::EnterBody {
                parameter_expressions,
            } = code.instruction(Target(pc)).ok_or(SnapshotError::Invalid)?
            {
                if parameter_expressions {
                    variables = if meta.strict { 1 } else { 2 };
                }
                break;
            }
        }
        Ok((meta.strict, variables))
    }

    async fn check_scopes<R>(
        &self,
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        cursor: Cursor,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let code = self
            .programs
            .borrowed(cursor.code.ok_or(SnapshotError::Invalid)?)
            .map_err(SnapshotError::link)?;
        let (strict, variables) = if let Some(callee) = cursor.callee {
            self.function_scope(input, &cursor, &code, callee)?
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
        if pin!(code.snapshot_depth(host, budget, input, cursor.pc)).await? != cursor.depth {
            return Err(SnapshotError::Invalid);
        }
        Ok(())
    }

    fn check_values<R, V, S>(
        &self,
        input: &mut Decoder<'_, H, R>,
        earlier: &ParkedFrames<Activation, V, S>,
        saved: &Saved<'_, Activation>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
        V: AsRef<[Value]>,
        S: AsRef<[Slot<Activation, V>]>,
    {
        let origin = jillclimb_parked_owner::origin(self.heap, &saved.context)?;
        for index in 0..earlier.len() {
            input.check()?;
            let prior = earlier.entry(index).map_err(Fault::widen)?;
            if jillclimb_parked_owner::generator(&prior.context) == Some(origin)
                || matches!((&prior.context, &saved.context),
                    (Activation::Guest(a), Activation::Guest(b)) if a.base == b.base)
            {
                return Err(SnapshotError::Invalid);
            }
        }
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
        let code = self
            .programs
            .borrowed(cursor.code.ok_or(SnapshotError::Invalid)?)
            .map_err(SnapshotError::link)?;
        let public = jillclimb_parked_registers::public(
            input,
            &code,
            cursor.function,
            self.heap,
            self.environments,
            earlier,
            saved,
        )?;
        for &value in public {
            input.check()?;
            self.guest(value)?;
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
        host: &H,
        meter: &mut Budget,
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
        if let Activation::Guest(cursor) = context {
            pin!(self.check_scopes(host, meter, input, cursor)).await?;
        }
        Ok(context)
    }
}
