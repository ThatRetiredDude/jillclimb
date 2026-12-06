//! Link parked frames to their owners, retained code, scopes and heap values.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use activation_site::{Site, YieldSource, site};
use bigint_store::{BigIntHost, BigInts};
use bytecode::{FunctionId, Instruction, Target};
use cursor::Cursor;
use environment::{EnvironmentHost, Environments, ScopeKind};
use heap::{GeneratorState, Heap, HeapHost, ObjectKind};
use policy::{Budget, Fault};
use programs::{CodeId, ProgramHost, Programs};
use snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use suspension::{Saved, SuspensionHost, Suspensions};
use value::{ObjectId, Value};
use vm_call::Activation;

pub struct Links<'a, H>
where
    H: HeapHost + ProgramHost + EnvironmentHost + BigIntHost,
{
    pub heap: &'a Heap<H>,
    pub programs: &'a Programs<H>,
    pub environments: &'a Environments<H>,
    pub integers: &'a BigInts<H>,
}

impl<H> Links<'_, H>
where
    H: HeapHost + ProgramHost + EnvironmentHost + BigIntHost + SuspensionHost<Activation>,
{
    pub fn write<W>(
        &self,
        out: &mut Encoder<'_, H, W>,
        frames: &Suspensions<H, Activation>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        frames.write_snapshot(out, |out, saved| {
            let Activation::Guest(cursor) = saved.context else {
                return Err(Fault::Unsupported.into());
            };
            if cursor.async_body.is_some() {
                return Err(Fault::Unsupported.into());
            }
            self.sync_site(saved.owner, cursor, saved.registers.len())?;
            out.u8(0)?;
            out.u32(cursor.pc.0)?;
            out.u32(cursor.callee.ok_or(Fault::InvalidState)?.index())?;
            out.u32(cursor.base.index())?;
            out.u32(cursor.current.index())?;
            out.u32(cursor.variable_scope.index())?;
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
        R: Reader,
    {
        let result = pin!(Suspensions::read_linked_snapshot(
            host,
            budget,
            input,
            async |meter, input, owner, registers| {
                let cursor = self.read_cursor(input, owner)?;
                self.sync_site(owner, cursor, registers)?;
                pin!(self.check_scopes(host, meter, input, cursor)).await?;
                Ok(Activation::Guest(cursor))
            },
            |input, earlier, saved| self.check_values(input, earlier, saved),
        ))
        .await;
        match result {
            Err(SnapshotError::Fault(Fault::InvalidState)) => Err(SnapshotError::Invalid),
            other => other,
        }
    }

    fn read_cursor<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        owner: ObjectId,
    ) -> Result<Cursor, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        if input.u8()? != 0 {
            return Err(SnapshotError::Invalid);
        }
        let pc = Target(input.u32()?);
        let callee = ObjectId::new(input.u32()?);
        // The callable is the sole source of both code identities. A parked
        // frame cannot carry a caller destination or constructor receiver.
        let ObjectKind::Function {
            program, function, ..
        } = self.heap.kind(callee)?
        else {
            return Err(SnapshotError::Invalid);
        };
        Ok(Cursor {
            pc,
            callee: Some(callee),
            code: Some(CodeId(program)),
            function: Some(FunctionId(function)),
            generator: Some(owner),
            base: self.environments.environment(input.u32()?)?,
            current: self.environments.environment(input.u32()?)?,
            variable_scope: self.environments.environment(input.u32()?)?,
            depth: input.u32()?,
            ..Cursor::script()
        })
    }

    fn sync_site(
        &self,
        owner: ObjectId,
        cursor: Cursor,
        registers: usize,
    ) -> Result<Site, Fault<H::Error>> {
        let ObjectKind::Generator(state) = self.heap.kind(owner)? else {
            return Err(Fault::InvalidState);
        };
        let callee = cursor.callee.ok_or(Fault::InvalidState)?;
        // The callable allocates its generator before returning to the
        // caller. Its public prototype and eventual resumer can be foreign.
        if cursor.generator != Some(owner)
            || cursor.resumer.is_some()
            || cursor.destination.is_some()
            || callee.index() >= owner.index()
            || self.heap.realm_of(callee)? != self.heap.realm_of(owner)?
        {
            return Err(Fault::InvalidState);
        }
        let here = site(self.heap, self.programs, cursor, registers)?;
        if here.sync_state() != Some(state) {
            return Err(Fault::InvalidState);
        }
        Ok(here)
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
        let callee = cursor.callee.ok_or(SnapshotError::Invalid)?;
        let ObjectKind::Function {
            program,
            function,
            environment,
            ..
        } = self.heap.kind(callee)?
        else {
            return Err(SnapshotError::Invalid);
        };
        let code = self
            .programs
            .borrowed(CodeId(program))
            .map_err(SnapshotError::link)?;
        let meta = code
            .function(FunctionId(function))
            .ok_or(SnapshotError::Invalid)?;
        let scopes = self.environments;
        let ScopeKind::Function(binding) = scopes.kind(cursor.base)? else {
            return Err(SnapshotError::Invalid);
        };
        if binding.callee != Some(callee)
            || binding.new_target.is_some()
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
            input.work(1)?;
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
        if cursor.depth < variables {
            return Err(SnapshotError::Invalid);
        }
        let mut scope = cursor.current;
        for depth in (1..=cursor.depth).rev() {
            input.work(1)?;
            let kind = scopes.kind(scope)?;
            if matches!(kind, ScopeKind::Function(_))
                || (meta.strict && matches!(kind, ScopeKind::With(_)))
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

    fn check_values<R>(
        &self,
        input: &mut Decoder<'_, H, R>,
        earlier: &Suspensions<H, Activation>,
        saved: &Saved<'_, Activation>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let Activation::Guest(cursor) = saved.context else {
            return Err(SnapshotError::Invalid);
        };
        for index in 0..earlier.len() {
            input.work(1)?;
            if let Activation::Guest(other) = earlier.entry(index)?.context
                && other.base == cursor.base
            {
                return Err(SnapshotError::Invalid);
            }
        }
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
        for &value in saved.arguments {
            input.work(1)?;
            // Original arguments predate their owner. Registers can point
            // forward, including to the generator itself or a yielded closure.
            let precedes = match value {
                Value::Object(id) => id.index() < saved.owner.index(),
                Value::Symbol(id) => id.index() < saved.owner.index(),
                Value::String(id) => {
                    id.index() < saved.owner.index() || string_unit::get(id).is_some()
                }
                Value::Undefined
                | Value::Null
                | Value::Boolean(_)
                | Value::Number(_)
                | Value::BigInt(_) => true,
            };
            if !precedes {
                return Err(SnapshotError::Invalid);
            }
            self.guest(value)?;
        }
        let code = self
            .programs
            .borrowed(cursor.code.ok_or(SnapshotError::Invalid)?)
            .map_err(SnapshotError::link)?;
        let public = parked_registers::public(
            input,
            &code,
            cursor.function.ok_or(SnapshotError::Invalid)?,
            self.heap,
            self.environments,
            earlier,
            saved,
        )?;
        for &value in public {
            input.work(1)?;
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

/// Each parked object owns one frame. Counting these during heap validation
/// and rejecting duplicate owners also detects missing frames at zero usage.
pub const fn parked(kind: ObjectKind) -> bool {
    matches!(
        kind,
        ObjectKind::Generator(GeneratorState::SuspendedStart | GeneratorState::SuspendedYield)
    )
}
