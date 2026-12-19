//! Iterator protocol expressed in ordinary guest calls.

#![no_std]

use core::convert::Infallible;

use jillclimb_lower_core::{
    Condition, Constant, Emitter, Exhausted, Forward, Instruction, ObjectCheck, Pass, Register,
    Slot, Target, Task,
};
use jillclimb_policy::Fault;

/// Keep the iterator and cached next method below the first scratch register.
#[derive(Clone, Copy)]
struct Window {
    iterator: Register,
    result: Register,
}

impl Window {
    fn new<W, F>(pass: &mut Pass<'_, W, F>, iterator: Register) -> Result<Self, Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        let next = pass.after(iterator)?;
        let result = pass.after(next)?;
        Ok(Self { iterator, result })
    }

    fn protocol<'p, 'a, W, F>(
        self,
        pass: &'p mut Pass<'a, W, F>,
        mode: Mode,
    ) -> Result<Protocol<'p, 'a, W, F>, Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        let next = pass.after(self.iterator)?;
        let callee = pass.after(self.result)?;
        let receiver = pass.after(callee)?;
        Ok(Protocol {
            pass,
            window: self,
            next,
            callee,
            receiver,
            mode,
        })
    }
}

/// The loop body may clobber its completion register and all higher ones.
/// Place the iterator below the body, and the value above it.
pub struct ForOf {
    completion: Register,
    body: Register,
    window: Window,
    kind: IteratorKind,
}

impl ForOf {
    pub fn new<W, F>(
        pass: &mut Pass<'_, W, F>,
        completion: Register,
        kind: IteratorKind,
    ) -> Result<Self, Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        let iterator = pass.after(completion)?;
        let mut window = Window::new(pass, iterator)?;
        let body = window.result;
        window.result = pass.after(body)?;
        Ok(Self {
            completion,
            body,
            window,
            kind,
        })
    }

    pub const fn body(&self) -> Register {
        self.body
    }

    pub const fn value(&self) -> Register {
        self.window.result
    }

    pub fn enter<W, F>(
        &self,
        pass: &mut Pass<'_, W, F>,
    ) -> Result<(Target, Exhausted), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        pass.load(self.body, Constant::Undefined)?;
        let mut protocol = self.window.protocol(pass, Mode::Iterate(self.kind))?;
        protocol.open()?;
        let repeat = protocol.pass.current();
        let done = protocol.advance()?;
        protocol.value()?;
        Ok((repeat, done))
    }

    pub fn close_on_throw<W, F>(&self, pass: &mut Pass<'_, W, F>) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        self.window
            .protocol(pass, Mode::Iterate(self.kind))?
            .close_on_throw(self.completion)
    }

    pub fn close<W, F>(&self, pass: &mut Pass<'_, W, F>) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        self.window
            .protocol(pass, Mode::Iterate(self.kind))?
            .close()
    }
}

/// Destructuring preserves [[Done]] across nested references and defaults.
#[derive(Clone, Copy)]
pub struct Pattern(Window);

impl Pattern {
    pub fn open<W, F>(pass: &mut Pass<'_, W, F>, src: Register) -> Result<Self, Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        let iterator = pass.after(src)?;
        let window = Window::new(pass, iterator)?;
        pass.emit(Instruction::Move { dst: iterator, src })?;
        window.protocol(pass, Mode::Pattern)?.open()?;
        Ok(Self(window))
    }

    pub const fn done(self) -> Register {
        self.0.result
    }

    pub fn advance<W, F>(
        self,
        pass: &mut Pass<'_, W, F>,
        value: Option<Register>,
        start: u32,
        end: u32,
    ) -> Result<Exhausted, Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        let window = if let Some(value) = value {
            self.preserving(value)?
        } else {
            Window {
                result: pass.after(self.done())?,
                ..self.0
            }
        };
        let mut protocol = window.protocol(pass, Mode::Pattern)?;
        protocol.pass.emit(Instruction::PatternNext {
            src: protocol.next,
            start,
            end,
        })?;
        let exhausted = protocol.advance()?;
        if value.is_some() {
            protocol.value()?;
        }
        Ok(exhausted)
    }

    pub fn close<W, F>(self, pass: &mut Pass<'_, W, F>) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        self.0.protocol(pass, Mode::Pattern)?.close()
    }

    pub fn close_on_throw<W, F>(self, pass: &mut Pass<'_, W, F>) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        let thrown = pass.after(self.done())?;
        Window {
            result: thrown,
            ..self.0
        }
        .protocol(pass, Mode::Pattern)?
        .close_on_throw(thrown)
    }

    pub fn close_on_return<W, F>(
        self,
        pass: &mut Pass<'_, W, F>,
        pending: Register,
    ) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        self.preserving(pending)?
            .protocol(pass, Mode::Pattern)?
            .close()
    }

    // Only these destinations come from the surrounding pattern or expression.
    const fn preserving(self, result: Register) -> Result<Window, Fault<Infallible>> {
        if result.0 <= self.done().0 {
            return Err(Fault::InvalidState);
        }
        Ok(Window { result, ..self.0 })
    }
}

#[derive(Clone, Copy)]
enum Mode {
    Iterate(IteratorKind),
    Pattern,
}

impl Mode {
    const fn kind(self) -> IteratorKind {
        match self {
            Self::Iterate(kind) => kind,
            Self::Pattern => IteratorKind::Sync,
        }
    }
}

struct Protocol<'p, 'a, W: Emitter, F: Slot<Task>> {
    pass: &'p mut Pass<'a, W, F>,
    window: Window,
    next: Register,
    callee: Register,
    receiver: Register,
    mode: Mode,
}

impl<W: Emitter, F: Slot<Task>> Protocol<'_, '_, W, F> {
    /// Replace the iterable with its iterator and retrieve the next method once.
    fn open(&mut self) -> Result<(), Fault<Infallible>> {
        if self.mode.kind() == IteratorKind::Sync {
            return self.open_sync();
        }
        self.method(Instruction::AsyncIteratorKey { dst: self.callee })?;
        let sync = self.pass.forward(Forward::Branch {
            test: self.callee,
            when: Condition::Nullish,
        })?;
        // GetIteratorFromMethod checks the immediate result of calling
        // @@asyncIterator. Only subsequent steps and closes are awaited.
        self.create_iterator()?;
        let ready = self.pass.forward(Forward::Jump)?;
        self.pass.patch(sync, self.pass.current())?;
        self.open_sync()?;
        self.pass.emit(Instruction::AsyncFromSync {
            dst: self.window.iterator,
            iterator: self.window.iterator,
            next: self.next,
        })?;
        self.pass.patch(ready, self.pass.current())?;
        self.get(self.next, self.window.iterator, "next")
    }

    /// Leave an iterator result in `result`. Patch the returned branch to
    /// the exhaustion path, which must skip reading the value and closing.
    fn advance(&mut self) -> Result<Exhausted, Fault<Infallible>> {
        let result = self.window.result;
        self.pass.emit(Instruction::Move {
            dst: self.callee,
            src: self.next,
        })?;
        self.call_result(result, None)?;
        self.require(result, ObjectCheck::Iterator)?;
        self.get(self.callee, result, "done")?;
        self.pass.exhausted(self.callee)
    }

    /// Read the value separately so elisions need not invoke its getter.
    fn value(&mut self) -> Result<(), Fault<Infallible>> {
        self.get(self.window.result, self.window.result, "value")
    }

    /// Close after a break, continue out of the loop, or return.
    fn close(&mut self) -> Result<(), Fault<Infallible>> {
        self.return_call(true)
    }

    /// A pending throw wins over a guest exception from retrieving or calling
    /// return. Host faults and quota exhaustion bypass these guest handlers.
    fn close_on_throw(&mut self, thrown: Register) -> Result<(), Fault<Infallible>> {
        let scopes = self.pass.scopes()?;
        let handler = self.pass.forward(Forward::Handler {
            dst: self.callee,
            scopes,
        })?;
        self.return_call(false)?;
        self.pass.patch(handler, self.pass.current())?;
        self.pass.emit(Instruction::Throw { src: thrown })?;
        Ok(())
    }

    /// ECMA-262 yield* delegates to the cached next method and looks up
    /// throw and return only on the corresponding abrupt resumption.
    fn delegate(&mut self, sent: Register) -> Result<(), Fault<Infallible>> {
        let result = self.window.result;
        self.open()?;
        self.pass.load(sent, Constant::Undefined)?;
        let next = self.pass.current();
        self.pass.emit(Instruction::Move {
            dst: self.callee,
            src: self.next,
        })?;
        let step = self.pass.current();
        self.send(sent)?;
        let done = self.pass.forward(Forward::Branch {
            test: self.callee,
            when: Condition::Truthy,
        })?;

        // Only the suspended yield receives an injected throw. Exceptions
        // from delegate calls and result getters escape to the outer scope.
        let more = self.pass.current();
        if self.mode.kind() == IteratorKind::Async {
            self.value()?;
        }
        let scopes = self.pass.scopes()?;
        let handler = self.pass.forward(Forward::Handler { dst: sent, scopes })?;
        let suspend = self.pass.forward(match self.mode.kind() {
            IteratorKind::Sync => Forward::YieldResult {
                dst: sent,
                src: result,
            },
            IteratorKind::Async => Forward::Yield {
                dst: sent,
                src: result,
            },
        })?;
        self.pass.emit(Instruction::Jump { target: next })?;
        self.pass.patch(handler, self.pass.current())?;
        self.get(self.callee, self.window.iterator, "throw")?;
        self.pass.emit(Instruction::Branch {
            test: self.callee,
            when: Condition::NotNullish,
            target: step,
        })?;

        // If throw is missing, close normally first. An error from return
        // takes precedence over the TypeError for the nullish throw method.
        self.pass.emit(Instruction::Move {
            dst: result,
            src: self.callee,
        })?;
        self.close()?;
        self.require(result, ObjectCheck::Iterator)?;

        self.pass.patch(done, self.pass.current())?;
        self.get(sent, result, "value")?;
        let normal = self.pass.forward(Forward::Jump)?;

        self.pass.patch(suspend, self.pass.current())?;
        self.get(self.callee, self.window.iterator, "return")?;
        let absent = self.pass.forward(Forward::Branch {
            test: self.callee,
            when: Condition::Nullish,
        })?;
        self.send(sent)?;
        self.pass.emit(Instruction::Branch {
            test: self.callee,
            when: Condition::Falsy,
            target: more,
        })?;
        self.get(sent, result, "value")?;
        if self.mode.kind() == IteratorKind::Async {
            let received = self.pass.forward(Forward::Jump)?;
            self.pass.patch(absent, self.pass.current())?;
            self.pass.emit(Instruction::Await {
                dst: sent,
                src: sent,
            })?;
            self.pass.patch(received, self.pass.current())?;
        } else {
            self.pass.patch(absent, self.pass.current())?;
        }
        self.pass.push(sent, Task::Patch(normal))?;
        self.pass.push(sent, Task::Return)
    }

    /// Even the first next call in a delegation receives one argument.
    fn send(&mut self, sent: Register) -> Result<(), Fault<Infallible>> {
        let result = self.window.result;
        self.call_result(result, Some(sent))?;
        self.require(result, ObjectCheck::Iterator)?;
        self.get(self.callee, result, "done")
    }

    fn open_sync(&mut self) -> Result<(), Fault<Infallible>> {
        self.method(Instruction::IteratorKey { dst: self.callee })?;
        self.create_iterator()?;
        self.get(self.next, self.window.iterator, "next")
    }

    fn method(&mut self, key: Instruction) -> Result<(), Fault<Infallible>> {
        self.pass.emit(key)?;
        self.pass.emit(Instruction::GetProperty {
            dst: self.callee,
            object: self.window.iterator,
            key: self.callee,
        })?;
        Ok(())
    }

    fn create_iterator(&mut self) -> Result<(), Fault<Infallible>> {
        self.call(self.window.iterator, None)?;
        self.require(self.window.iterator, ObjectCheck::Iterator)?;
        Ok(())
    }

    fn return_call(&mut self, check_result: bool) -> Result<(), Fault<Infallible>> {
        self.get(self.callee, self.window.iterator, "return")?;
        let absent = self.pass.forward(Forward::Branch {
            test: self.callee,
            when: Condition::Nullish,
        })?;
        self.call_result(self.callee, None)?;
        if check_result {
            self.require(self.callee, ObjectCheck::Close)?;
        }
        self.pass.patch(absent, self.pass.current())
    }

    fn require(&mut self, src: Register, kind: ObjectCheck) -> Result<(), Fault<Infallible>> {
        let kind = if matches!(self.mode, Mode::Pattern) {
            ObjectCheck::Pattern
        } else {
            kind
        };
        self.pass.emit(Instruction::RequireObject { src, kind })?;
        Ok(())
    }

    fn call_result(
        &mut self,
        dst: Register,
        sent: Option<Register>,
    ) -> Result<(), Fault<Infallible>> {
        self.call(dst, sent)?;
        if self.mode.kind() == IteratorKind::Async {
            self.pass.emit(Instruction::Await { dst, src: dst })?;
        }
        Ok(())
    }

    fn call(&mut self, dst: Register, sent: Option<Register>) -> Result<(), Fault<Infallible>> {
        self.pass.emit(Instruction::Move {
            dst: self.receiver,
            src: self.window.iterator,
        })?;
        if let Some(src) = sent {
            let dst = self.pass.after(self.receiver)?;
            self.pass.emit(Instruction::Move { dst, src })?;
        }
        self.pass.emit(Instruction::Call {
            dst,
            callee: self.callee,
            count: u32::from(sent.is_some()),
        })?;
        Ok(())
    }

    fn get(
        &mut self,
        dst: Register,
        object: Register,
        name: &str,
    ) -> Result<(), Fault<Infallible>> {
        let constant = self.pass.string(name.encode_utf16())?;
        self.pass.emit(Instruction::LoadConstant {
            dst: self.callee,
            constant,
        })?;
        self.pass.emit(Instruction::GetProperty {
            dst,
            object,
            key: self.callee,
        })?;
        Ok(())
    }
}

/// A synchronous iterator produces each result directly. An asynchronous
/// iterator can deliver the result of each step or close through a promise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IteratorKind {
    Sync,
    Async,
}

/// Keep the resumption value below the iterator and call temporaries.
pub fn delegate<W, F>(
    pass: &mut Pass<'_, W, F>,
    sent: Register,
    kind: IteratorKind,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    let iterator = pass.after(sent)?;
    Window::new(pass, iterator)?
        .protocol(pass, Mode::Iterate(kind))?
        .delegate(sent)
}

/// Array elements and spread arguments both use `IteratorStepValue`. Neither
/// path calls return on exhaustion or abrupt completion of an iterator step.
pub fn spread<W, F>(
    pass: &mut Pass<'_, W, F>,
    iterator: Register,
    append: impl FnOnce(&mut Pass<'_, W, F>, Register) -> Result<(), Fault<Infallible>>,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    let window = Window::new(pass, iterator)?;
    let value = window.result;
    let mut protocol = window.protocol(pass, Mode::Iterate(IteratorKind::Sync))?;
    protocol.open()?;
    let head = protocol.pass.current();
    let done = protocol.advance()?;
    protocol.value()?;
    append(pass, value)?;
    pass.emit(Instruction::Jump { target: head })?;
    pass.patch(done, pass.current())
}
