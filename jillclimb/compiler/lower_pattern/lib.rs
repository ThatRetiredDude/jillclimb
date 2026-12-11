//! Declaration, initialization and assignment of destructuring patterns.
#![no_std]

use core::convert::Infallible;

use jillclimb_lexer::identifier_chars;
use jillclimb_lower_core::{
    BinaryOp, Condition, Constant, Declaration, Emitter, Forward, Instruction, Pass, PatternMode,
    Register, Slot, Task,
};
use jillclimb_lower_elements::Elements;
use jillclimb_lower_ref::Reference;
use jillclimb_policy::Fault;
use jillclimb_syntax::{Id, Kind, Node};

#[derive(Clone, Copy)]
pub struct Step(Stage);

impl Step {
    /// One array continuation stays on the stack throughout each element,
    /// including its computed target, initializer and nested patterns.
    pub fn close_on_return<W, F>(
        self,
        pass: &mut Pass<'_, W, F>,
        pending: Register,
    ) -> Result<(), Fault<Infallible>>
    where
        W: Emitter,
        F: Slot<Task>,
    {
        if let Stage::Array { elements, .. } = self.0 {
            elements.close_on_return(pass, pending)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Stage {
    Array {
        item: Option<Id>,
        mode: PatternMode,
        elements: Elements,
    },
    Object {
        item: Id,
        mode: PatternMode,
        saved: Option<Register>,
    },
    Key {
        input: Register,
        target: Id,
        mode: PatternMode,
        computed: bool,
    },
    Member {
        reference: Reference,
        source: Source,
        initializer: Option<Id>,
        strict: bool,
    },
}

#[derive(Clone, Copy)]
enum Source {
    Value(Register),
    Property { object: Register, key: Register },
    ObjectRest { object: Register, count: u32 },
    Element(Elements),
    ArrayRest(Elements),
}

/// Information needed during function declaration instantiation.
#[derive(Default)]
pub struct Bindings {
    pub has_expressions: bool,
    pub binds_arguments: bool,
}

/// Follow binding edges only. A computed key or default may itself
/// contain a function with declarations in an unrelated scope.
pub fn for_each_name<W, F>(
    pass: &mut Pass<'_, W, F>,
    root: Id,
    mut emit: impl FnMut(&mut Pass<'_, W, F>, Node) -> Result<(), Fault<Infallible>>,
) -> Result<Bindings, Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    let mut result = Bindings::default();
    let mut id = root;
    loop {
        pass.charge(1)?;
        let mut node = pass.node(id)?;
        if node.kind == Kind::BindingIdentifier {
            let token = pass.token(node)?;
            pass.charge(token.len())?;
            result.binds_arguments |= identifier_chars(token).eq("arguments".chars());
            emit(pass, node)?;
        } else if node.kind == Kind::Property {
            let key = pass.node(node.first_child.ok_or(Fault::InvalidState)?)?;
            result.has_expressions |= key.kind == Kind::ComputedName;
            id = key.next.ok_or(Fault::InvalidState)?;
            continue;
        } else if matches!(node.kind, Kind::DefaultValue | Kind::Rest | Kind::Shorthand) {
            result.has_expressions |= node.kind == Kind::DefaultValue;
            id = node.first_child.ok_or(Fault::InvalidState)?;
            continue;
        } else if matches!(node.kind, Kind::ArrayBinding | Kind::ObjectBinding) {
            if let Some(child) = node.first_child {
                id = child;
                continue;
            }
        } else if node.kind != Kind::Hole {
            return Err(Fault::Unsupported);
        }
        loop {
            if id == root {
                return Ok(result);
            }
            pass.charge(1)?;
            let parent_id = node.parent.ok_or(Fault::InvalidState)?;
            let parent = pass.node(parent_id)?;
            if matches!(parent.kind, Kind::ArrayBinding | Kind::ObjectBinding)
                && let Some(next) = node.next
            {
                id = next;
                break;
            }
            id = parent_id;
            node = parent;
        }
    }
}

pub fn inspect<W, F>(pass: &mut Pass<'_, W, F>, id: Id) -> Result<Bindings, Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    for_each_name(pass, id, |_, _| Ok(()))
}

pub fn declare<W, F>(
    pass: &mut Pass<'_, W, F>,
    id: Id,
    kind: Declaration,
) -> Result<Bindings, Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    for_each_name(pass, id, |pass, node| {
        let name = pass.name(node)?;
        pass.emit(Instruction::Declare { name, kind })?;
        Ok(())
    })
}

/// Destructuring assignment returns its input. All temporary registers
/// and all evaluations within the pattern therefore live above `src`.
pub fn start<W, F>(
    pass: &mut Pass<'_, W, F>,
    src: Register,
    id: Id,
    mode: PatternMode,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step>,
{
    let kind = pass.node(id)?.kind;
    if matches!(kind, Kind::ObjectBinding | Kind::ObjectPattern) {
        let node = pass.take(id)?;
        // RequireObjectCoercible precedes all key evaluations, even in {}.
        let property = match first_property(pass, node)? {
            Some(name) => pass.name(name)?,
            None => pass.constant(Constant::Undefined)?,
        };
        pass.emit(Instruction::RequireCoercible { src, property })?;
        if let Some(item) = node.first_child {
            // In postorder the node before this pattern is its last child.
            // Only a rest property needs an exclusion list of saved keys.
            let last = id
                .index()
                .checked_sub(1)
                .and_then(Id::new)
                .ok_or(Fault::InvalidState)?;
            let saved = if pass.node(last)?.kind == Kind::Rest {
                Some(pass.after(src)?)
            } else {
                None
            };
            pass.push(src, Step(Stage::Object { item, mode, saved }))?;
        }
        return Ok(());
    }
    if matches!(kind, Kind::ArrayBinding | Kind::ArrayPattern) {
        let node = pass.take(id)?;
        let item = node.first_child;
        let elements = Elements::open(pass, src, node.span.start, node.span.end)?;
        return pass.push(
            src,
            Step(Stage::Array {
                item,
                mode,
                elements,
            }),
        );
    }
    let scratch = if mode == PatternMode::Initialize
        || matches!(kind, Kind::Identifier | Kind::BindingIdentifier)
    {
        src
    } else {
        pass.after(src)?
    };
    prepare(pass, scratch, Source::Value(src), id, mode)
}

pub fn resume<W, F>(
    pass: &mut Pass<'_, W, F>,
    dst: Register,
    step: Step,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step>,
{
    match step.0 {
        Stage::Array {
            item,
            mode,
            elements,
        } => {
            let Some(id) = item else {
                return elements.finish(pass);
            };
            let node = pass.node(id)?;
            pass.push(
                dst,
                Step(Stage::Array {
                    item: node.next,
                    mode,
                    elements,
                }),
            )?;
            if node.kind == Kind::Hole {
                pass.take(id)?;
                return elements.step(pass, None);
            }
            let (source, target) = if node.kind == Kind::Rest {
                let target = pass.take(id)?.first_child.ok_or(Fault::InvalidState)?;
                (Source::ArrayRest(elements), target)
            } else {
                (Source::Element(elements), id)
            };
            prepare(pass, elements.scratch(), source, target, mode)
        }
        Stage::Object { item, mode, saved } => {
            let property = pass.take(item)?;
            let first = property.first_child.ok_or(Fault::InvalidState)?;
            let key = if let Some(key) = saved {
                key
            } else {
                pass.after(dst)?
            };
            if let Some(item) = property.next {
                let saved = if saved.is_some() {
                    Some(pass.after(key)?)
                } else {
                    None
                };
                pass.push(dst, Step(Stage::Object { item, mode, saved }))?;
            }
            if property.kind == Kind::Rest {
                if saved.is_none() || property.next.is_some() {
                    return Err(Fault::InvalidState);
                }
                let count = key
                    .0
                    .checked_sub(dst.0)
                    .and_then(|n| n.checked_sub(1))
                    .ok_or(Fault::InvalidState)?;
                return prepare(
                    pass,
                    key,
                    Source::ObjectRest { object: dst, count },
                    first,
                    mode,
                );
            }
            if property.kind == Kind::Property {
                let name = pass.node(first)?;
                let target = name.next.ok_or(Fault::InvalidState)?;
                let computed = !matches!(name.kind, Kind::String | Kind::PropertyName);
                pass.push(
                    key,
                    Step(Stage::Key {
                        input: dst,
                        target,
                        mode,
                        computed,
                    }),
                )?;
                return pass.push(key, Task::Node(first));
            }
            if property.kind == Kind::Shorthand {
                let mut name = pass.node(first)?;
                if name.kind == Kind::DefaultValue {
                    name = pass.node(name.first_child.ok_or(Fault::InvalidState)?)?;
                }
                let constant = pass.name(name)?;
                pass.emit(Instruction::LoadConstant { dst: key, constant })?;
                let scratch = pass.after(key)?;
                return prepare(
                    pass,
                    scratch,
                    Source::Property { object: dst, key },
                    first,
                    mode,
                );
            }
            Err(Fault::InvalidState)
        }
        Stage::Key {
            input,
            target,
            mode,
            computed,
        } => {
            if computed {
                pass.emit(Instruction::ToPropertyKey { dst, src: dst })?;
            }
            let scratch = pass.after(dst)?;
            prepare(
                pass,
                scratch,
                Source::Property {
                    object: input,
                    key: dst,
                },
                target,
                mode,
            )
        }
        Stage::Member {
            reference,
            source,
            initializer,
            strict,
        } => {
            let value = reference.value(pass, dst)?;
            let store = reference.put(value, strict);
            transfer(
                pass,
                value,
                source,
                Task::Emit(store),
                initializer.map(Task::Node),
            )
        }
    }
}

// ECMA-262 §13.15.5 evaluates the assignment reference before reading a
// property or iterator element, but writes it after evaluating the default.
fn prepare<W, F>(
    pass: &mut Pass<'_, W, F>,
    dst: Register,
    source: Source,
    id: Id,
    mode: PatternMode,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task> + Slot<Step>,
{
    let (target, initializer) = if pass.node(id)?.kind == Kind::DefaultValue {
        let target = pass.take(id)?.first_child.ok_or(Fault::InvalidState)?;
        (
            target,
            Some(pass.node(target)?.next.ok_or(Fault::InvalidState)?),
        )
    } else {
        (id, None)
    };
    let bare = pass.ungroup(target)?;
    let kind = pass.node(bare)?.kind;
    if mode == PatternMode::Assign && kind == Kind::Member {
        let node = pass.take(bare)?;
        return jillclimb_lower_ref::member(pass, dst, node, |reference| {
            Step(Stage::Member {
                reference,
                source,
                initializer,
                strict: node.strict,
            })
        });
    }
    let mut init = initializer.map(Task::Node);
    let store = if matches!(kind, Kind::Identifier | Kind::BindingIdentifier) {
        let node = pass.take(bare)?;
        let name = pass.name(node)?;
        if bare == target
            && let Some(rhs) = initializer
        {
            init = Some(Task::Named(rhs, name));
        }
        Task::Emit(match mode {
            PatternMode::Assign => Instruction::PutResolved {
                reference: pass.resolve(name)?,
                value: dst,
                strict: node.strict,
            },
            PatternMode::Initialize => Instruction::Initialize { name, src: dst },
        })
    } else if matches!(
        kind,
        Kind::ObjectBinding | Kind::ObjectPattern | Kind::ArrayBinding | Kind::ArrayPattern
    ) {
        Task::Pattern(bare, mode)
    } else {
        return Err(Fault::Unsupported);
    };
    transfer(pass, dst, source, store, init)
}

fn transfer<W, F>(
    pass: &mut Pass<'_, W, F>,
    dst: Register,
    source: Source,
    store: Task,
    init: Option<Task>,
) -> Result<(), Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    match source {
        Source::Value(src) => {
            if src != dst {
                pass.emit(Instruction::Move { dst, src })?;
            }
        }
        Source::Property { object, key } => {
            pass.emit(Instruction::GetProperty { dst, object, key })?;
        }
        Source::ObjectRest { object, count } => {
            pass.emit(Instruction::NewObject { dst })?;
            pass.emit(Instruction::CopyDataProperties {
                dst,
                src: object,
                count,
            })?;
        }
        Source::Element(elements) => elements.step(pass, Some(dst))?,
        Source::ArrayRest(elements) => elements.rest(pass, dst)?,
    }
    pass.push(dst, store)?;
    if let Some(init) = init {
        // Only undefined selects a default. Null remains a real value.
        let test = pass.after(dst)?;
        pass.load(test, Constant::Undefined)?;
        pass.emit(Instruction::Binary {
            dst: test,
            op: BinaryOp::StrictEqual,
            left: dst,
            right: test,
        })?;
        let skip = pass.forward(Forward::Branch {
            test,
            when: Condition::Falsy,
        })?;
        pass.push(dst, Task::Patch(skip))?;
        pass.push(dst, init)?;
    }
    Ok(())
}

// A diagnostic can name a static property without evaluating a
// computed key, default, assignment reference or rest target.
fn first_property<W, F>(
    pass: &Pass<'_, W, F>,
    node: Node,
) -> Result<Option<Node>, Fault<Infallible>>
where
    W: Emitter,
    F: Slot<Task>,
{
    let Some(first) = node.first_child else {
        return Ok(None);
    };
    let property = pass.node(first)?;
    if !matches!(property.kind, Kind::Property | Kind::Shorthand) {
        return Ok(None);
    }
    let mut key = pass.node(property.first_child.ok_or(Fault::InvalidState)?)?;
    if key.kind == Kind::DefaultValue {
        key = pass.node(key.first_child.ok_or(Fault::InvalidState)?)?;
    }
    Ok(matches!(
        key.kind,
        Kind::PropertyName | Kind::String | Kind::Identifier | Kind::BindingIdentifier
    )
    .then_some(key))
}
