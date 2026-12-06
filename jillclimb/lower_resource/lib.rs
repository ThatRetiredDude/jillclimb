//! Resource records live in guest registers until lexical scope exit.
#![forbid(unsafe_code)]
#![no_std]

use bytecode::{BinaryOp, CodeHost, Condition, Constant, Instruction, Register, Target};
use lower_core::{Pass, Slot, Task};
use policy::Fault;
use syntax::{Id, Kind};

/// A block can have several declarations. A loop head has exactly one
/// declaration, followed by children which belong to the loop itself.
#[derive(Clone, Copy)]
pub enum Resources {
    Statements(Id),
    LoopHead(Id),
}

/// Adjacent method and receiver registers form a zero-argument call
/// window. The statement body can use any register above the records.
#[derive(Clone, Copy)]
pub struct Records {
    next: Register,
    body: Register,
    last: Id,
    asynchronous: bool,
}

impl Records {
    pub fn open<H, F>(
        pass: &mut Pass<'_, H, F>,
        dst: Register,
        declarations: Resources,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let tag = pass.after(dst)?;
        let next = pass.after(tag)?;
        let mut body = next;
        let (Resources::Statements(first) | Resources::LoopHead(first)) = declarations;
        let mut item = Some(first);
        let mut last = first;
        let mut asynchronous = false;
        while let Some(id) = item {
            pass.charge(1)?;
            let statement = pass.node(id)?;
            if matches!(statement.kind, Kind::Using | Kind::AwaitUsing) {
                last = id;
                let awaited = statement.kind == Kind::AwaitUsing;
                asynchronous |= awaited;
                let mut binding = statement.first_child;
                while let Some(id) = binding {
                    pass.charge(1)?;
                    // Reset the method on every entry. A later declaration
                    // might never be reached, or its initializer might throw.
                    let record = Record::take(pass, &mut body, awaited)?;
                    pass.load(record.method, Constant::Undefined)?;
                    binding = pass.node(id)?.next;
                }
            }
            if matches!(declarations, Resources::LoopHead(_)) {
                break;
            }
            item = statement.next;
        }
        if next == body {
            return Err(Fault::InvalidState);
        }
        pass.emit(Instruction::Move {
            dst: body,
            src: dst,
        })?;
        Ok(Self {
            next,
            body,
            last,
            asynchronous,
        })
    }

    pub const fn body(self) -> Register {
        self.body
    }

    /// Capture the method once, while the binding is still uninitialized.
    /// A failed lookup or callable check leaves this record inactive.
    pub fn acquire<H, F>(
        &mut self,
        pass: &mut Pass<'_, H, F>,
        src: Register,
        asynchronous: bool,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let record = Record::take(pass, &mut self.next, asynchronous)?;
        if self.next.0 > self.body.0 {
            return Err(Fault::InvalidState);
        }
        let skip = if asynchronous {
            let object = pass.emit(Instruction::Branch {
                test: src,
                when: Condition::NotNullish,
                target: pass.current(),
            })?;
            // Null distinguishes a registered async placeholder from an
            // unreached declaration, whose method remains undefined.
            pass.load(record.method, Constant::Null)?;
            let done = pass.emit(Instruction::Jump {
                target: pass.current(),
            })?;
            pass.patch(object, pass.current())?;
            done
        } else {
            pass.emit(Instruction::Branch {
                test: src,
                when: Condition::Nullish,
                target: pass.current(),
            })?
        };
        pass.emit(Instruction::RequireObject { src })?;
        let temp = pass.after(Register(self.body.0.max(src.0)))?;
        get_method(pass, temp, src, asynchronous)?;
        if let Some(fallback) = record.fallback {
            pass.load(fallback, Constant::Boolean(false))?;
            let found = pass.emit(Instruction::Branch {
                test: temp,
                when: Condition::NotNullish,
                target: pass.current(),
            })?;
            get_method(pass, temp, src, false)?;
            pass.load(fallback, Constant::Boolean(true))?;
            pass.patch(found, pass.current())?;
        }
        pass.emit(Instruction::RequireCallable { src: temp })?;
        pass.emit(Instruction::Move {
            dst: record.receiver,
            src,
        })?;
        pass.emit(Instruction::Move {
            dst: record.method,
            src: temp,
        })?;
        pass.patch(skip, pass.current())
    }

    /// Dispose in reverse order, accumulating errors even after a
    /// disposer throws. Only a pending throw needs a `SuppressedError`.
    pub fn dispose<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        dst: Register,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        if self.next != self.body {
            return Err(Fault::InvalidState);
        }
        let tag = pass.after(dst)?;
        let first = pass.after(tag)?;
        let scopes = pass.scopes()?;
        let test = pass.after(self.body)?;
        let awaiting = if self.asynchronous {
            let needs = pass.after(test)?;
            let awaited = pass.after(needs)?;
            pass.load(needs, Constant::Boolean(false))?;
            pass.load(awaited, Constant::Boolean(false))?;
            Some(Awaiting { needs, awaited })
        } else {
            None
        };
        let mut cleanup = Disposal {
            pass,
            dst,
            tag,
            scopes,
            result: self.body,
            test,
            awaiting,
        };
        let mut end = self.body;
        let mut item = self.last;
        loop {
            cleanup.pass.charge(1)?;
            let node = cleanup.pass.node(item)?;
            if matches!(node.kind, Kind::Using | Kind::AwaitUsing) {
                let awaited = node.kind == Kind::AwaitUsing;
                // Every binding in this declaration has the same layout.
                // Read just the count, taking registers from the high end.
                let mut binding = node.first_child;
                while let Some(id) = binding {
                    cleanup.pass.charge(1)?;
                    let width = if awaited { 3 } else { 2 };
                    end.0 = end.0.checked_sub(width).ok_or(Fault::InvalidState)?;
                    if end.0 < first.0 {
                        return Err(Fault::InvalidState);
                    }
                    let mut pos = end;
                    let record = Record::take(cleanup.pass, &mut pos, awaited)?;
                    if let Some(fallback) = record.fallback {
                        cleanup.asynchronous(record.method, fallback)?;
                    } else {
                        cleanup.synchronous(record.method)?;
                    }
                    binding = cleanup.pass.node(id)?.next;
                }
            }
            if end == first {
                break;
            }
            // The previous sibling ends just before this postorder subtree.
            let start = usize::try_from(node.subtree_start).map_err(|_| Fault::Overflow)?;
            let previous = start
                .checked_sub(1)
                .and_then(Id::new)
                .ok_or(Fault::InvalidState)?;
            if previous >= item || cleanup.pass.node(previous)?.next != Some(item) {
                return Err(Fault::InvalidState);
            }
            item = previous;
        }
        cleanup.deferred()
    }
}

struct Record {
    method: Register,
    receiver: Register,
    fallback: Option<Register>,
}

impl Record {
    fn take<H, F>(
        pass: &mut Pass<'_, H, F>,
        next: &mut Register,
        asynchronous: bool,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let method = *next;
        let receiver = pass.after(method)?;
        *next = pass.after(receiver)?;
        let fallback = if asynchronous {
            let flag = *next;
            *next = pass.after(flag)?;
            Some(flag)
        } else {
            None
        };
        Ok(Self {
            method,
            receiver,
            fallback,
        })
    }
}

struct Disposal<'p, 'a, H: CodeHost, F: Slot<Task>> {
    pass: &'p mut Pass<'a, H, F>,
    dst: Register,
    tag: Register,
    scopes: u32,
    result: Register,
    test: Register,
    awaiting: Option<Awaiting>,
}

impl<H, F> Disposal<'_, '_, H, F>
where
    H: CodeHost,
    F: Slot<Task>,
{
    fn synchronous(&mut self, method: Register) -> Result<(), Fault<H::Error>> {
        let absent = self.branch(method, Condition::Nullish)?;
        self.deferred()?;
        let handler = self.call(method)?;
        let success = self.pass.emit(Instruction::Jump {
            target: self.pass.current(),
        })?;
        self.pass.patch(handler, self.pass.current())?;
        self.error()?;
        self.pass.patch(success, self.pass.current())?;
        self.pass.patch(absent, self.pass.current())
    }

    fn asynchronous(
        &mut self,
        method: Register,
        fallback: Register,
    ) -> Result<(), Fault<H::Error>> {
        let awaiting = self.awaiting.ok_or(Fault::InvalidState)?;
        let invoke = self.branch(method, Condition::NotNullish)?;
        self.compare(method, Constant::Null)?;
        let absent = self.branch(self.test, Condition::Falsy)?;
        self.pass.load(awaiting.needs, Constant::Boolean(true))?;
        let deferred = self.pass.emit(Instruction::Jump {
            target: self.pass.current(),
        })?;

        self.pass.patch(invoke, self.pass.current())?;
        let handler = self.call(method)?;
        let direct = self.branch(fallback, Condition::Falsy)?;
        self.pass.emit(Instruction::DisposeResult {
            dst: self.result,
            rejected: false,
        })?;
        let wrapped = self.pass.emit(Instruction::Jump {
            target: self.pass.current(),
        })?;
        self.pass.patch(handler, self.pass.current())?;
        // A synchronous throw by @@asyncDispose goes straight to error
        // accumulation. A throw by its sync fallback rejects a promise.
        let threw = self.branch(fallback, Condition::Falsy)?;
        self.pass.emit(Instruction::DisposeResult {
            dst: self.result,
            rejected: true,
        })?;

        self.pass.patch(direct, self.pass.current())?;
        self.pass.patch(wrapped, self.pass.current())?;
        self.pass.load(awaiting.awaited, Constant::Boolean(true))?;
        let handler = self.handler()?;
        self.pass.emit(Instruction::Await {
            dst: self.result,
            src: self.result,
        })?;
        let success = self.pass.emit(Instruction::Jump {
            target: self.pass.current(),
        })?;
        self.pass.patch(handler, self.pass.current())?;
        self.pass.patch(threw, self.pass.current())?;
        self.error()?;
        self.pass.patch(success, self.pass.current())?;
        self.pass.patch(deferred, self.pass.current())?;
        self.pass.patch(absent, self.pass.current())
    }

    /// Nullish async resources require a turn before a live synchronous
    /// method or at scope exit, unless an async result has been awaited.
    /// Awaiting a placeholder clears needsAwait without setting hasAwaited.
    fn deferred(&mut self) -> Result<(), Fault<H::Error>> {
        let Some(awaiting) = self.awaiting else {
            return Ok(());
        };
        let unnecessary = self.branch(awaiting.needs, Condition::Falsy)?;
        let awaited = self.branch(awaiting.awaited, Condition::Truthy)?;
        self.pass.load(self.result, Constant::Undefined)?;
        self.pass.emit(Instruction::Await {
            dst: self.result,
            src: self.result,
        })?;
        self.pass.load(awaiting.needs, Constant::Boolean(false))?;
        self.pass.patch(unnecessary, self.pass.current())?;
        self.pass.patch(awaited, self.pass.current())
    }

    fn error(&mut self) -> Result<(), Fault<H::Error>> {
        self.compare(self.tag, Constant::Boolean(true))?;
        let first_error = self.branch(self.test, Condition::Falsy)?;
        self.pass.emit(Instruction::SuppressedError {
            dst: self.result,
            error: self.result,
            suppressed: self.dst,
        })?;
        self.pass.patch(first_error, self.pass.current())?;
        self.pass.emit(Instruction::Move {
            dst: self.dst,
            src: self.result,
        })?;
        self.pass.load(self.tag, Constant::Boolean(true))
    }

    fn compare(&mut self, left: Register, value: Constant) -> Result<(), Fault<H::Error>> {
        self.pass.load(self.test, value)?;
        self.pass.emit(Instruction::Binary {
            dst: self.test,
            op: BinaryOp::StrictEqual,
            left,
            right: self.test,
        })?;
        Ok(())
    }

    fn call(&mut self, callee: Register) -> Result<Target, Fault<H::Error>> {
        let handler = self.handler()?;
        self.pass.emit(Instruction::Call {
            dst: self.result,
            callee,
            count: 0,
        })?;
        Ok(handler)
    }

    fn handler(&mut self) -> Result<Target, Fault<H::Error>> {
        self.pass.emit(Instruction::Handler {
            dst: self.result,
            scopes: self.scopes,
            target: self.pass.current(),
        })
    }

    fn branch(&mut self, test: Register, when: Condition) -> Result<Target, Fault<H::Error>> {
        self.pass.emit(Instruction::Branch {
            test,
            when,
            target: self.pass.current(),
        })
    }
}

#[derive(Clone, Copy)]
struct Awaiting {
    needs: Register,
    awaited: Register,
}

fn get_method<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    object: Register,
    asynchronous: bool,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    pass.emit(Instruction::DisposeKey { dst, asynchronous })?;
    pass.emit(Instruction::GetProperty {
        dst,
        object,
        key: dst,
    })?;
    Ok(())
}
