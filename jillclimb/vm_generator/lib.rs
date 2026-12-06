//! Synchronous ECMAScript generators on the ordinary guest frame stack.
#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use bytecode::{FunctionKind, Instruction, Register, Target};
use call::ErrorKind;
use cursor::Cursor;
use frames::Stack;
use functions::Invocation;
use heap::{GeneratorState, Heap, HeapHost, ObjectKind};
use intrinsic::{GeneratorMethod, Intrinsic};
use policy::{Budget, Fault};
use programs::{ProgramHost, Programs};
use suspension::{SuspensionHost, Suspensions};
use to_object::get_prototype_from_constructor;
use value::{ObjectId, Value};
use vm_call::{Activation, Flow, Generator};
use vm_flow::{read, write};

pub struct Generators<'a, H>
where
    H: HeapHost + ProgramHost + SuspensionHost<Activation>,
{
    pub host: &'a H,
    pub heap: &'a mut Heap<H>,
    pub programs: &'a Programs<H>,
    pub suspensions: &'a mut Suspensions<H, Activation>,
}

impl<H> Generators<'_, H>
where
    H: HeapHost + ProgramHost + SuspensionHost<Activation>,
{
    /// Only the outer dispatch loop drives guest code. An interruption
    /// during a transfer retires the realm like any other guest mutation.
    pub async fn run(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        action: Generator,
    ) -> Result<Flow, Fault<H::Error>> {
        match action {
            Generator::Park => pin!(self.park(stack)).await,
            Generator::Resume(method, target, sent) => {
                pin!(self.resume(stack, method, target, sent)).await
            }
            Generator::Finish(completion) => {
                let Activation::Guest(cursor) = stack.pop()? else {
                    return Err(Fault::InvalidState);
                };
                let owner = self.executing(cursor)?;
                self.heap
                    .transition(self.host, stack.budget(), owner, |_| {
                        Ok(ObjectKind::Generator(GeneratorState::Completed))
                    })?;
                let result = match completion {
                    Ok(value) => Ok(pin!(self.result(stack.budget(), value, true)).await?),
                    Err(reason) => Err(reason),
                };
                Ok(Flow::Complete(cursor.destination, result))
            }
        }
    }

    async fn park(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
    ) -> Result<Flow, Fault<H::Error>> {
        let view = stack.top()?;
        let Activation::Guest(mut cursor) = *view.context else {
            return Err(Fault::InvalidState);
        };
        let instruction = self.site(cursor, view.registers.len())?;
        let (owner, result) = match instruction {
            Site::Start => {
                if cursor.generator.is_some() {
                    return Err(Fault::InvalidState);
                }
                let budget = stack.budget();
                let parent = get_prototype_from_constructor(
                    self.host,
                    budget,
                    self.heap,
                    cursor.callee.ok_or(Fault::InvalidState)?,
                    Intrinsic::GeneratorPrototype,
                )?;
                pin!(self.heap.reserve(self.host, budget, 1, 0)).await?;
                let owner = self.heap.create_object(
                    self.host,
                    budget,
                    ObjectKind::Generator(GeneratorState::SuspendedStart),
                    Some(parent),
                )?;
                cursor.generator = Some(owner);
                (owner, Value::Object(owner))
            }
            Site::Yield { src, .. } => {
                let owner = self.executing(cursor)?;
                let result = match src {
                    YieldSource::Value(src) => {
                        let value = read(view.registers, src)?;
                        pin!(self.result(stack.budget(), value, false)).await?
                    }
                    YieldSource::IteratorResult(src) => {
                        let result = read(view.registers, src)?;
                        if !matches!(result, Value::Object(_)) {
                            return Err(Fault::InvalidState);
                        }
                        self.heap.check_value(result)?;
                        result
                    }
                };
                self.heap
                    .transition(self.host, stack.budget(), owner, |_| {
                        Ok(ObjectKind::Generator(GeneratorState::SuspendedYield))
                    })?;
                (owner, result)
            }
        };
        // Keep the PC at the suspension instruction. A later throw must
        // find its handler there. The old caller's register has no meaning
        // after suspension, even when the two callers share the same code.
        let destination = cursor.destination.take();
        *stack.top()?.context = Activation::Guest(cursor);
        pin!(self.suspensions.suspend(self.host, stack, owner)).await?;
        Ok(Flow::Complete(destination, Ok(result)))
    }

    async fn resume(
        &mut self,
        stack: &mut Stack<'_, H, Activation>,
        method: GeneratorMethod,
        target: Invocation,
        sent: Value,
    ) -> Result<Flow, Fault<H::Error>> {
        let Value::Object(owner) = target.receiver else {
            return Ok(Flow::Error(ErrorKind::Type));
        };
        let ObjectKind::Generator(mut state) = self.heap.kind(owner)? else {
            return Ok(Flow::Error(ErrorKind::Type));
        };
        if target.new_target.is_some() || state == GeneratorState::Executing {
            return Ok(Flow::Error(ErrorKind::Type));
        }
        if state == GeneratorState::SuspendedStart && method != GeneratorMethod::Next {
            self.heap
                .transition(self.host, stack.budget(), owner, |budget| {
                    self.suspensions.discard(self.host, budget, owner)?;
                    Ok(ObjectKind::Generator(GeneratorState::Completed))
                })?;
            state = GeneratorState::Completed;
        }
        if state == GeneratorState::Completed {
            let value = match method {
                GeneratorMethod::Next => Value::Undefined,
                GeneratorMethod::Return => sent,
                GeneratorMethod::Throw => return Ok(Flow::Complete(None, Err(sent))),
                GeneratorMethod::Constructor => return Err(Fault::InvalidState),
            };
            let result = pin!(self.result(stack.budget(), value, true)).await?;
            return Ok(Flow::Complete(target.destination, Ok(result)));
        }
        pin!(self.suspensions.resume(self.host, stack, owner)).await?;
        let view = stack.top()?;
        let Activation::Guest(cursor) = view.context else {
            return Err(Fault::InvalidState);
        };
        if cursor.generator != Some(owner) || cursor.destination.is_some() {
            return Err(Fault::InvalidState);
        }
        let instruction = self.site(*cursor, view.registers.len())?;
        if instruction.state() != state {
            return Err(Fault::InvalidState);
        }
        cursor.destination = target.destination;
        self.heap.transition(self.host, view.budget, owner, |_| {
            Ok(ObjectKind::Generator(GeneratorState::Executing))
        })?;
        match instruction {
            Site::Start => {
                cursor.advance()?;
            }
            Site::Yield { dst, returned, .. } => {
                if method == GeneratorMethod::Throw {
                    return Ok(Flow::Complete(None, Err(sent)));
                }
                write(view.registers, dst, sent)?;
                if method == GeneratorMethod::Return {
                    cursor.pc = returned;
                } else {
                    cursor.advance()?;
                }
            }
        }
        Ok(Flow::Run)
    }

    fn executing(&self, cursor: Cursor) -> Result<ObjectId, Fault<H::Error>> {
        let owner = cursor.generator.ok_or(Fault::InvalidState)?;
        if self.heap.kind(owner)? != ObjectKind::Generator(GeneratorState::Executing) {
            return Err(Fault::InvalidState);
        }
        Ok(owner)
    }

    fn site(&self, cursor: Cursor, registers: usize) -> Result<Site, Fault<H::Error>> {
        let callee = cursor.callee.ok_or(Fault::InvalidState)?;
        let ObjectKind::Function {
            program, function, ..
        } = self.heap.kind(callee)?
        else {
            return Err(Fault::InvalidState);
        };
        let code = cursor.code.ok_or(Fault::InvalidState)?;
        let id = cursor.function.ok_or(Fault::InvalidState)?;
        let table = self.programs.get(code).ok_or(Fault::InvalidState)?;
        let meta = table.function(id).ok_or(Fault::InvalidState)?;
        let bounds = table.bounds(Some(id)).ok_or(Fault::InvalidState)?;
        if cursor.construct.is_some()
            || code.0 != program
            || id.0 != function
            || !matches!(
                meta.kind,
                FunctionKind::Generator | FunctionKind::GeneratorMethod
            )
            || usize::try_from(meta.registers).ok() != Some(registers)
            || cursor.pc.0 < bounds.start.0
            || cursor.pc.0 >= bounds.end.0
        {
            return Err(Fault::InvalidState);
        }
        let instruction = table.instruction(cursor.pc).ok_or(Fault::InvalidState)?;
        if matches!(instruction, Instruction::GeneratorStart) {
            Ok(Site::Start)
        } else if let Instruction::Yield { dst, src, returned } = instruction {
            Ok(Site::Yield {
                dst,
                src: YieldSource::Value(src),
                returned,
            })
        } else if let Instruction::YieldResult { dst, src, returned } = instruction {
            Ok(Site::Yield {
                dst,
                src: YieldSource::IteratorResult(src),
                returned,
            })
        } else {
            Err(Fault::InvalidState)
        }
    }

    async fn result(
        &mut self,
        budget: &mut Budget,
        value: Value,
        done: bool,
    ) -> Result<Value, Fault<H::Error>> {
        pin!(self.heap.reserve(
            self.host,
            budget,
            iterator_result::SLOTS,
            iterator_result::UNITS
        ))
        .await?;
        let result = iterator_result::create(self.host, budget, self.heap, value, done)?;
        Ok(Value::Object(result))
    }
}

enum Site {
    Start,
    Yield {
        dst: Register,
        src: YieldSource,
        returned: Target,
    },
}

enum YieldSource {
    Value(Register),
    IteratorResult(Register),
}

impl Site {
    const fn state(&self) -> GeneratorState {
        match self {
            Self::Start => GeneratorState::SuspendedStart,
            Self::Yield { .. } => GeneratorState::SuspendedYield,
        }
    }
}
