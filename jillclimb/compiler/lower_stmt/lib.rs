//! Stackless lowering of control-flow statements.
//!
//! The destination holds the value that ECMA-262's `UpdateEmpty` would
//! substitute for an empty completion. Statement lists and labels inherit
//! it. If, loops and switch start with undefined and preserve subsequent
//! nonempty completions across breaks, continues and case fallthrough.

#![no_std]

use core::convert::Infallible;

use jillclimb_bytecode::{
    BinaryOp, CodeHost, Condition, Constant, Forward, Instruction, Register, Target,
};
use jillclimb_lexer::identifier_chars;
use jillclimb_lower_core::{Exit, Jump, Pass, Pending, Slot, Task};
use jillclimb_lower_iteration::{Head, Tail};
use jillclimb_lower_try::Resources;
use jillclimb_policy::Fault;
use jillclimb_syntax::{Id, Kind, Node};

/// A continuation on the compiler's host-provided work stack.
#[derive(Clone, Copy, Debug)]
pub struct Step(Action);

#[derive(Clone, Copy, Debug)]
enum Action {
    If(Id),
    Else(Id, Pending),
    LabelEnd {
        name: Id,
        exit: Jump,
    },
    For {
        per_iteration: bool,
        test: Id,
        update: Id,
        body: Id,
    },
    Updated {
        test: Id,
        body: Id,
        entry: Jump,
        paths: Loop,
    },
    Tested {
        body: Id,
        entry: Option<Jump>,
        paths: Loop,
    },
    LoopEnd(Loop),
    Iterate(Head),
    IterationEnd(Tail),
    Switch(Id),
    CaseTest {
        clause: Id,
        fallthrough: Option<Jump>,
        paths: Switch,
    },
    CaseEnd {
        next: Option<Id>,
        miss: Pending,
        paths: Switch,
    },
}

#[derive(Clone, Copy, Debug)]
struct Loop {
    exit: Jump,
    repeat: Target,
}

#[derive(Clone, Copy, Debug)]
struct Switch {
    exit: Jump,
    default: Option<Target>,
}

struct Flow<'p, 'a, H: CodeHost, F: Slot<Task> + Slot<Step>> {
    pass: &'p mut Pass<'a, H, F>,
    dst: Register,
}

impl<H, F> Flow<'_, '_, H, F>
where
    H: CodeHost,
    F: Slot<Task>
        + Slot<Step>
        + Slot<jillclimb_lower_function::Step>
        + Slot<jillclimb_lower_try::Step>,
{
    fn start(&mut self, node: Node) -> Result<(), Fault<Infallible>> {
        if matches!(node.kind, Kind::Break | Kind::Continue) {
            return self.abrupt(node);
        }
        if node.kind == Kind::Label {
            return self.label(node);
        }
        if matches!(node.kind, Kind::ForIn | Kind::ForOf | Kind::ForAwaitOf) {
            let head = Head::new(self.pass, node)?;
            self.push(Action::Iterate(head))?;
            return head.rhs(self.pass, self.dst);
        }
        self.pass.load(self.dst, Constant::Undefined)?;
        let first = node.first_child.ok_or(Fault::InvalidState)?;
        if matches!(node.kind, Kind::While | Kind::DoWhile) {
            let second = self.sibling(first)?;
            let (entry, exit) = self.trampoline()?;
            let paths = Loop {
                exit,
                repeat: self.pass.current(),
            };
            if node.kind == Kind::DoWhile {
                // The initial jump skips the test. A continue runs it.
                return self.loop_test(second, first, Some(entry), paths);
            }
            self.pass.patch(entry, paths.repeat)?;
            return self.loop_test(first, second, None, paths);
        }
        if node.kind == Kind::If {
            let then = self.sibling(first)?;
            self.push(Action::If(then))?;
        } else if node.kind == Kind::For {
            let init = self.pass.node(first)?;
            if matches!(
                init.kind,
                Kind::Let | Kind::Const | Kind::Using | Kind::AwaitUsing
            ) {
                self.scope()?;
                jillclimb_lower_binding::declare(self.pass, init)?;
                if matches!(init.kind, Kind::Using | Kind::AwaitUsing) {
                    // The resources outlive the test, body and update.
                    self.dst = jillclimb_lower_try::resources(
                        self.pass,
                        self.dst,
                        Resources::LoopHead(first),
                    )?;
                }
            }
            let test = self.sibling(first)?;
            let update = self.sibling(test)?;
            let body = self.sibling(update)?;
            self.push(Action::For {
                per_iteration: init.kind == Kind::Let,
                test,
                update,
                body,
            })?;
        } else if node.kind == Kind::Switch {
            if let Some(clause) = self.pass.node(first)?.next {
                self.push(Action::Switch(clause))?;
            }
        } else {
            return Err(Fault::InvalidState);
        }
        let arg = self.pass.after(self.dst)?;
        self.pass.push(arg, Task::Node(first))
    }

    fn resume(&mut self, action: Action) -> Result<(), Fault<Infallible>> {
        match action {
            Action::If(then) => {
                let test = self.pass.after(self.dst)?;
                let miss = self.pass.forward(Forward::Branch {
                    test,
                    when: Condition::Falsy,
                })?;
                if let Some(alternate) = self.pass.node(then)?.next {
                    self.push(Action::Else(alternate, miss))?;
                } else {
                    self.pass.push(self.dst, Task::Patch(miss))?;
                }
                self.pass.push(self.dst, Task::Node(then))
            }
            Action::Else(alternate, miss) => {
                let end = self.pass.jump()?;
                self.pass.patch(miss, self.pass.current())?;
                self.pass.push(self.dst, Task::Patch(end.into()))?;
                self.pass.push(self.dst, Task::Node(alternate))
            }
            Action::LabelEnd { exit, .. } => self.pass.patch(exit, self.pass.current()),
            Action::For {
                per_iteration,
                test,
                update,
                body,
            } => {
                // Closures in a let initializer capture different cells from
                // those in the first test. Each update also starts a fresh set.
                if per_iteration {
                    self.pass.emit(Instruction::CloneScope)?;
                }
                let (entry, exit) = self.trampoline()?;
                let paths = Loop {
                    exit,
                    repeat: self.pass.current(),
                };
                if per_iteration {
                    self.pass.emit(Instruction::CloneScope)?;
                }
                self.push(Action::Updated {
                    test,
                    body,
                    entry,
                    paths,
                })?;
                let arg = self.pass.after(self.dst)?;
                self.pass.push(arg, Task::Node(update))
            }
            Action::Updated {
                test,
                body,
                entry,
                paths,
            } => {
                // First iteration skips the update. A continue runs it.
                self.pass.patch(entry, self.pass.current())?;
                if self.pass.node(test)?.kind == Kind::Empty {
                    self.pass.take(test)?;
                    self.loop_body(body, paths)
                } else {
                    self.loop_test(test, body, None, paths)
                }
            }
            Action::Tested { body, entry, paths } => {
                let test = self.pass.after(self.dst)?;
                self.pass.emit(Instruction::Branch {
                    test,
                    when: Condition::Falsy,
                    target: paths.exit.target(),
                })?;
                if let Some(entry) = entry {
                    self.pass.patch(entry, self.pass.current())?;
                }
                self.loop_body(body, paths)
            }
            Action::LoopEnd(paths) => {
                self.pass.emit(Instruction::Jump {
                    target: paths.repeat,
                })?;
                self.pass.patch(paths.exit, self.pass.current())
            }
            Action::Iterate(head) => {
                let tail = head.enter(self.pass, self.dst)?;
                self.push(Action::IterationEnd(tail))?;
                head.body(self.pass, self.dst, tail)
            }
            Action::IterationEnd(tail) => tail.finish(self.pass, self.dst),
            Action::Switch(clause) => {
                jillclimb_lower_binding::case_block(self.pass, self.dst, clause)?;
                let (entry, exit) = self.trampoline()?;
                self.pass.patch(entry, self.pass.current())?;
                self.clause(
                    clause,
                    None,
                    Switch {
                        exit,
                        default: None,
                    },
                )
            }
            Action::CaseTest {
                clause,
                fallthrough,
                paths,
            } => {
                let left = self.pass.after(self.dst)?;
                let right = self.pass.after(left)?;
                self.pass.emit(Instruction::Binary {
                    op: BinaryOp::StrictEqual,
                    dst: right,
                    left,
                    right,
                })?;
                let miss = self.pass.forward(Forward::Branch {
                    test: right,
                    when: Condition::Falsy,
                })?;
                let node = self.pass.node(clause)?;
                let test = node.first_child.ok_or(Fault::InvalidState)?;
                let first = self.pass.node(test)?.next;
                self.case_body(node.next, first, miss, fallthrough, paths)
            }
            Action::CaseEnd { next, miss, paths } => {
                if let Some(next) = next {
                    let fallthrough = self.pass.jump()?;
                    self.pass.patch(miss, self.pass.current())?;
                    self.clause(next, Some(fallthrough), paths)
                } else {
                    let end = self.pass.current();
                    self.pass.patch(miss, paths.default.unwrap_or(end))?;
                    self.pass.patch(paths.exit, end)
                }
            }
        }
    }

    fn loop_test(
        &mut self,
        test: Id,
        body: Id,
        entry: Option<Jump>,
        paths: Loop,
    ) -> Result<(), Fault<Infallible>> {
        self.push(Action::Tested { body, entry, paths })?;
        let arg = self.pass.after(self.dst)?;
        self.pass.push(arg, Task::Node(test))
    }

    fn loop_body(&mut self, body: Id, paths: Loop) -> Result<(), Fault<Infallible>> {
        self.push(Action::LoopEnd(paths))?;
        self.pass.push(self.dst, Task::Node(body))
    }

    fn scope(&mut self) -> Result<(), Fault<Infallible>> {
        self.pass.emit(Instruction::EnterScope)?;
        self.pass
            .push(self.dst, Task::Emit(Instruction::LeaveScope))
    }

    // Each case has two entries. The previous test's miss enters the
    // selector. A completed body jumps directly to the next body, skipping
    // its selector and any side effects. Default is selected on the last miss.
    fn clause(
        &mut self,
        clause: Id,
        fallthrough: Option<Jump>,
        mut paths: Switch,
    ) -> Result<(), Fault<Infallible>> {
        let node = self.pass.take(clause)?;
        if node.kind == Kind::Case {
            let test = node.first_child.ok_or(Fault::InvalidState)?;
            self.push(Action::CaseTest {
                clause,
                fallthrough,
                paths,
            })?;
            let discriminant = self.pass.after(self.dst)?;
            let arg = self.pass.after(discriminant)?;
            return self.pass.push(arg, Task::Node(test));
        }
        if node.kind == Kind::Default && paths.default.is_none() {
            let miss = self.pass.forward(Forward::Jump)?;
            paths.default = Some(self.pass.current());
            return self.case_body(node.next, node.first_child, miss, fallthrough, paths);
        }
        Err(Fault::InvalidState)
    }

    fn case_body(
        &mut self,
        next: Option<Id>,
        first: Option<Id>,
        miss: Pending,
        fallthrough: Option<Jump>,
        paths: Switch,
    ) -> Result<(), Fault<Infallible>> {
        if let Some(from) = fallthrough {
            self.pass.patch(from, self.pass.current())?;
        }
        self.push(Action::CaseEnd { next, miss, paths })?;
        if let Some(first) = first {
            self.pass.push(self.dst, Task::Statements(first, None))?;
        }
        Ok(())
    }

    fn label(&mut self, node: Node) -> Result<(), Fault<Infallible>> {
        let name = node.first_child.ok_or(Fault::InvalidState)?;
        let body = self.pass.take(name)?.next.ok_or(Fault::InvalidState)?;
        let (entry, exit) = self.trampoline()?;
        self.pass.patch(entry, self.pass.current())?;
        self.push(Action::LabelEnd { name, exit })?;
        self.pass.push(self.dst, Task::Node(body))
    }

    fn abrupt(&mut self, node: Node) -> Result<(), Fault<Infallible>> {
        let mut label = None;
        if let Some(id) = node.first_child {
            let name = self.pass.take(id)?;
            label = Some(self.pass.token(name)?);
        }
        let continuing = node.kind == Kind::Continue;
        let mut repeat = None;
        for index in (0..self.pass.depth()).rev() {
            let Some((_, Step(action))) = self.pass.frame::<Step>(index)? else {
                continue;
            };
            let paths = if let Action::LoopEnd(paths) = action {
                Some(paths)
            } else if let Action::IterationEnd(tail) = action {
                Some(Loop {
                    exit: tail.exit(),
                    repeat: tail.repeat(),
                })
            } else {
                None
            };
            if let Some(paths) = paths {
                if label.is_none() {
                    let target = if continuing {
                        paths.repeat
                    } else {
                        paths.exit.target()
                    };
                    return self.unwind(index, target);
                }
                // A valid continue label directly wraps an iteration
                // statement, possibly through further labels.
                repeat = Some((index, paths.repeat));
            } else if let Action::CaseEnd { paths, .. } = action
                && label.is_none()
                && !continuing
            {
                return self.unwind(index, paths.exit.target());
            } else if let Action::LabelEnd { name, exit } = action
                && let Some(label) = label
            {
                let name = self.pass.token(self.pass.node(name)?)?;
                self.pass.charge(label.len())?;
                self.pass.charge(name.len())?;
                if identifier_chars(label).eq(identifier_chars(name)) {
                    if continuing {
                        let (index, target) = repeat.ok_or(Fault::InvalidState)?;
                        return self.unwind(index, target);
                    }
                    return self.unwind(index, exit.target());
                }
            }
        }
        Err(Fault::InvalidState)
    }

    fn unwind(&mut self, destination: usize, target: Target) -> Result<(), Fault<Infallible>> {
        self.pass.push(
            self.dst,
            Task::Abrupt(Exit::Jump {
                destination,
                target,
            }),
        )
    }

    // One forward exit jump serves any number of breaks without a
    // variable-sized list of pending instruction patches.
    fn trampoline(&mut self) -> Result<(Jump, Jump), Fault<Infallible>> {
        let entry = self.pass.jump()?;
        let exit = self.pass.jump()?;
        Ok((entry, exit))
    }

    fn push(&mut self, action: Action) -> Result<(), Fault<Infallible>> {
        self.pass.push(self.dst, Step(action))
    }

    fn sibling(&self, id: Id) -> Result<Id, Fault<Infallible>> {
        self.pass.node(id)?.next.ok_or(Fault::InvalidState)
    }
}

/// Start a control-flow statement after the caller takes its syntax node.
pub fn start<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    node: Node,
) -> Result<(), Fault<Infallible>>
where
    H: CodeHost,
    F: Slot<Task>
        + Slot<Step>
        + Slot<jillclimb_lower_function::Step>
        + Slot<jillclimb_lower_try::Step>,
{
    Flow { pass, dst }.start(node)
}

/// Resume after lowering one child of a control-flow statement.
pub fn resume<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    step: Step,
) -> Result<(), Fault<Infallible>>
where
    H: CodeHost,
    F: Slot<Task>
        + Slot<Step>
        + Slot<jillclimb_lower_function::Step>
        + Slot<jillclimb_lower_try::Step>,
{
    Flow { pass, dst }.resume(step.0)
}
