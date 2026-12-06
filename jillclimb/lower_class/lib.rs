//! Class definition evaluation and the separate regions of class constructors.

#![no_std]
#![forbid(unsafe_code)]

use bytecode::{
    CodeHost, Constant, ConstantId, Declaration, Function, FunctionId, FunctionKind, Instruction,
    Register, Target,
};
use lower_class_method::{Home, backing_name};
use lower_core::{Pass, Slot, Task};
use lower_decorator::Window;
use policy::Fault;
use syntax::{Id, Kind, Node, Span};

#[derive(Clone, Copy)]
pub struct Step(Operation);

#[derive(Clone, Copy)]
enum Operation {
    Decorators(Option<Id>, Id, Name, Window),
    Heritage(Id, Definition),
    Element(Elements),
    Define(Elements),
    Finish(Completion, Register),
    Initializer(Id),
    EndInitializer(FunctionKind, Target),
    DefaultConstructor(Definition, u32),
}

#[derive(Clone, Copy)]
struct Elements {
    current: Id,
    key: Register,
    completion: Completion,
    methods: Option<Id>,
    private_scope: bool,
}

#[derive(Clone, Copy)]
struct Completion {
    binding: Option<ConstantId>,
    statics: Option<Id>,
    decorators: Option<Window>,
}

impl Completion {
    fn start<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        class: Register,
        scratch: Register,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task> + Slot<Step>,
    {
        if self.decorators.is_some() || self.statics.is_some() {
            return pass.push(class, Step(Operation::Finish(self, scratch)));
        }
        self.initialize(pass, class)
    }

    fn initialize<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        class: Register,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        if let Some(name) = self.binding {
            pass.emit(Instruction::Initialize { name, src: class })?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Definition {
    source: Span,
    name: Name,
    derived: bool,
    decorators: Option<Window>,
}

#[derive(Clone, Copy)]
enum Name {
    Anonymous,
    Binding(ConstantId),
    Fixed(ConstantId),
    Computed(Register),
}

impl Name {
    const fn fixed(self) -> Option<ConstantId> {
        if let Self::Binding(id) | Self::Fixed(id) = self {
            Some(id)
        } else {
            None
        }
    }
}

/// Only opposite accessor halves can share a private name. Skip the
/// lookup entirely until an opposite declaration has occurred.
#[derive(Default)]
struct Accessors {
    getter: Option<Id>,
    setter: Option<Id>,
}

impl Accessors {
    fn paired<H, F>(
        &mut self,
        pass: &mut Pass<'_, H, F>,
        current: Id,
        kind: Kind,
        key: Node,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let (mut next, opposite) = if kind == Kind::Getter {
            self.getter.get_or_insert(current);
            (self.setter, Kind::Setter)
        } else if kind == Kind::Setter {
            self.setter.get_or_insert(current);
            (self.getter, Kind::Getter)
        } else {
            return Ok(false);
        };
        let spelling = pass.token(key)?;
        while let Some(id) = next {
            if id == current {
                break;
            }
            pass.charge(1)?;
            let outer = pass.node(id)?;
            next = outer.next;
            let member = member(pass, outer)?;
            if member.kind == opposite {
                let name = pass.node(member.first_child.ok_or(Fault::InvalidState)?)?;
                if name.kind == Kind::PrivateIdentifier {
                    let earlier = pass.token(name)?;
                    pass.charge(earlier.len())?;
                    pass.charge(spelling.len())?;
                    if lexer::identifier_chars(earlier).eq(lexer::identifier_chars(spelling)) {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }
}

pub fn start<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    node: Node,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
{
    create(pass, dst, node, Name::Anonymous)
}

pub fn named<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    node: Node,
    name: ConstantId,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
{
    create(pass, dst, node, Name::Fixed(name))
}

/// Infer a class constructor name from the evaluated key unless the
/// expression has an explicit class binding.
pub fn computed<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    node: Node,
    key: Register,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
{
    create(pass, dst, node, Name::Computed(key))
}

pub fn resume<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    step: Step,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task>
        + Slot<Step>
        + Slot<lower_class_method::Step>
        + Slot<lower_decorator::Step>
        + Slot<lower_function::Step>,
{
    let (kind, entry, span, name) = match step.0 {
        Operation::Decorators(next, id, inferred, window) => {
            if let Some(expression) = next {
                let next = pass.node(expression)?.next;
                let receiver = pass.after(dst)?;
                let following = pass.after(receiver)?;
                pass.push(
                    following,
                    Step(Operation::Decorators(next, id, inferred, window)),
                )?;
                return pass.push(dst, Task::Callee(expression));
            }
            let node = pass.node(id)?;
            return begin(pass, dst, node, inferred, Some(window));
        }
        Operation::Heritage(id, definition) => {
            let body = pass.take(id)?;
            return instantiate(pass, dst, body, definition);
        }
        Operation::Element(cursor) => return element(pass, dst, cursor),
        Operation::Define(cursor) => return define(pass, dst, cursor),
        Operation::Finish(completion, scratch) => {
            if let Some(window) = completion.decorators {
                window.apply(pass, dst, scratch)?;
            }
            completion.initialize(pass, dst)?;
            if let Some(id) = completion.statics {
                statics(pass, dst, id, scratch)?;
            }
            if let Some(window) = completion.decorators {
                window.finish(pass, dst, scratch)?;
            }
            return Ok(());
        }
        Operation::Initializer(id) => return initializer(pass, dst, id),
        // ClassFieldDefinitionEvaluation and ClassStaticBlockDefinitionEvaluation
        // give their synthetic functions empty source text.
        Operation::EndInitializer(kind, entry) => (kind, entry, Span::default(), None),
        Operation::DefaultConstructor(definition, fields) => {
            let entry = pass.current();
            let kind = if definition.derived {
                pass.emit(Instruction::DerivedStart { fields })?;
                pass.emit(Instruction::SuperConstructor { dst })?;
                // The default constructor forwards the original argument list
                // directly, without consulting a guest iterator.
                pass.emit(Instruction::ForwardSuper { dst, callee: dst })?;
                pass.emit(Instruction::BindThis { src: dst })?;
                FunctionKind::DerivedClass
            } else {
                for index in 0..fields {
                    pass.charge(1)?;
                    pass.emit(Instruction::RunField { index })?;
                }
                FunctionKind::Class
            };
            (kind, entry, definition.source, definition.name.fixed())
        }
    };
    pass.load(dst, Constant::Undefined)?;
    pass.emit(Instruction::Return { src: dst })?;
    pass.end_function(Function {
        kind,
        strict: true,
        entry,
        registers: 1,
        length: 0,
        name,
        source_start: span.start,
        source_end: span.end,
    })
}

fn create<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    node: Node,
    inferred: Name,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
{
    let declaration = node.kind == Kind::ClassDeclaration && matches!(inferred, Name::Anonymous);
    // A declaration's empty completion preserves the preceding statement value.
    let class = if declaration { pass.after(dst)? } else { dst };
    if let Some(first) = pass.class_prefix(node)? {
        // Evaluate references in the enclosing environment before the inner
        // class binding, private names or heritage are established.
        let prefix = pass.take(first)?;
        let head = pass.node(pass.definition_head(node)?)?;
        let id = head.parent.ok_or(Fault::InvalidState)?;
        let expression = prefix.first_child.ok_or(Fault::InvalidState)?;
        let window = Window::new(class);
        let callee = window.first(pass)?;
        return pass.push(
            callee,
            Step(Operation::Decorators(
                Some(expression),
                id,
                inferred,
                window,
            )),
        );
    }
    begin(pass, class, node, inferred, None)
}

fn begin<H, F>(
    pass: &mut Pass<'_, H, F>,
    class: Register,
    node: Node,
    inferred: Name,
    decorators: Option<Window>,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
{
    let declaration = node.kind == Kind::ClassDeclaration && matches!(inferred, Name::Anonymous);
    let mut body = pass.take(pass.definition_head(node)?)?;
    let binding = if body.kind == Kind::BindingIdentifier {
        let name = pass.name(body)?;
        body = pass.take(body.next.ok_or(Fault::InvalidState)?)?;
        Some(name)
    } else {
        None
    };
    let definition = Definition {
        source: node.span,
        name: if let Some(id) = binding {
            Name::Binding(id)
        } else {
            inferred
        },
        derived: body.kind == Kind::Extends,
        decorators,
    };
    if let Some(window) = decorators {
        // The context name is the original key, even if a static element
        // or an earlier decorator replaces the constructor's name property.
        let dst = window.name(pass)?;
        if let Name::Computed(src) = definition.name {
            pass.emit(Instruction::Move { dst, src })?;
        } else {
            let constant = match definition.name.fixed() {
                Some(id) => id,
                None => pass.string("".encode_utf16())?,
            };
            pass.emit(Instruction::LoadConstant { dst, constant })?;
        }
    }
    if let Some(name) = binding {
        // Computed names run with the class binding uninitialized. Methods
        // retain this immutable inner binding even if the outer one changes.
        pass.emit(Instruction::EnterScope)?;
        pass.emit(Instruction::Declare {
            name,
            kind: Declaration::Const,
        })?;
        let initialize = Instruction::Initialize { name, src: class };
        if declaration {
            pass.push(class, Task::Emit(initialize))?;
        }
        pass.push(class, Task::Emit(Instruction::LeaveScope))?;
    }
    if definition.derived {
        let id = body.next.ok_or(Fault::InvalidState)?;
        let expression = body.first_child.ok_or(Fault::InvalidState)?;
        let parent = pass.after(class)?;
        pass.push(class, Step(Operation::Heritage(id, definition)))?;
        return pass.push(parent, Task::Node(expression));
    }
    instantiate(pass, class, body, definition)
}

fn instantiate<H, F>(
    pass: &mut Pass<'_, H, F>,
    class: Register,
    body: Node,
    definition: Definition,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
{
    if body.kind != Kind::ClassBody {
        return Err(Fault::InvalidState);
    }
    let name = definition.name;
    let binding = if let Name::Binding(id) = name {
        Some(id)
    } else {
        None
    };
    if definition.derived {
        let parent = pass.after(class)?;
        let prototype = pass.after(parent)?;
        pass.emit(Instruction::PrepareHeritage {
            dst: prototype,
            parent,
        })?;
    }
    let (function, private_scope) = prepare(pass, body, definition)?;
    let closure = if definition.derived {
        let heritage = pass.after(class)?;
        let named = if let Name::Computed(key) = name {
            let prototype = pass.after(heritage)?;
            let dst = pass.after(prototype)?;
            pass.emit(Instruction::Move { dst, src: key })?;
            true
        } else {
            false
        };
        Instruction::DerivedClosure {
            dst: class,
            function,
            heritage,
            named,
        }
    } else if let Name::Computed(key) = name {
        Instruction::NamedClosure {
            dst: class,
            function,
            key,
        }
    } else {
        Instruction::Closure {
            dst: class,
            function,
        }
    };
    pass.emit(closure)?;
    let completion = Completion {
        binding,
        decorators: definition.decorators,
        statics: None,
    };
    if let Some(first) = body.first_child {
        let prototype = pass.after(class)?;
        let key = pass.after(prototype)?;
        let constant = pass.string("prototype".encode_utf16())?;
        pass.emit(Instruction::LoadConstant { dst: key, constant })?;
        pass.emit(Instruction::GetProperty {
            dst: prototype,
            object: class,
            key,
        })?;
        let cursor = Elements {
            current: first,
            key,
            completion,
            methods: None,
            private_scope,
        };
        pass.push(class, Step(Operation::Element(cursor)))?;
    } else {
        let scratch = if definition.decorators.is_some() {
            pass.after(class)?
        } else {
            class
        };
        completion.start(pass, class, scratch)?;
    }
    Ok(())
}

/// Establish every private name before computed keys run. Even an
/// anonymous class allocates fresh identities on each evaluation.
fn prepare<H, F>(
    pass: &mut Pass<'_, H, F>,
    body: Node,
    definition: Definition,
) -> Result<(FunctionId, bool), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_function::Step>,
{
    let mut next = body.first_child;
    let mut count = 0u32;
    let mut explicit = None;
    // A closure made during heritage evaluation retains the enclosing
    // private environment, even after the new class shadows a name.
    let shared = !definition.derived && matches!(definition.name, Name::Binding(_));
    let mut private_scope = false;
    let mut accessors = Accessors::default();
    while let Some(id) = next {
        pass.charge(1)?;
        let outer = pass.node(id)?;
        let member = member(pass, outer)?;
        if member.kind == Kind::Constructor {
            let key = pass.take(member.first_child.ok_or(Fault::InvalidState)?)?;
            explicit = Some(key.next.ok_or(Fault::InvalidState)?);
        } else if member.kind != Kind::StaticBlock {
            if matches!(member.kind, Kind::Field | Kind::AutoAccessor) && outer.kind != Kind::Static
            {
                count = count.checked_add(1).ok_or(Fault::Overflow)?;
            }
            let key = pass.node(member.first_child.ok_or(Fault::InvalidState)?)?;
            let auto = member.kind == Kind::AutoAccessor;
            if !shared && !private_scope && (auto || key.kind == Kind::PrivateIdentifier) {
                pass.emit(Instruction::EnterScope)?;
                private_scope = true;
            }
            if key.kind == Kind::PrivateIdentifier
                && !accessors.paired(pass, id, member.kind, key)?
            {
                let name = pass.name(key)?;
                pass.emit(Instruction::Declare {
                    name,
                    kind: Declaration::PrivateName,
                })?;
            }
            if auto {
                let name = backing_name(pass, member.span.start)?;
                pass.emit(Instruction::Declare {
                    name,
                    kind: Declaration::PrivateName,
                })?;
            }
        }
        next = outer.next;
    }
    let function = if let Some(id) = explicit {
        let name = definition.name.fixed();
        let kind = if definition.derived {
            lower_function::Constructor::Derived(count)
        } else {
            lower_function::Constructor::Base(count)
        };
        lower_function::constructor(pass, id, name, kind)?
    } else {
        pass.defer(
            Register(0),
            Step(Operation::DefaultConstructor(definition, count)),
        )?
    };
    Ok((function, private_scope))
}

fn element<H, F>(
    pass: &mut Pass<'_, H, F>,
    class: Register,
    cursor: Elements,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    let outer = pass.take(cursor.current)?;
    let member = if outer.kind == Kind::Static {
        pass.take(outer.first_child.ok_or(Fault::InvalidState)?)?
    } else {
        outer
    };
    // A key can contain nested definitions. Keep only one pending step
    // until it is evaluated, even for a minimal one-field class.
    pass.push(class, Step(Operation::Define(cursor)))?;
    if !matches!(member.kind, Kind::Constructor | Kind::StaticBlock) {
        let property = member.first_child.ok_or(Fault::InvalidState)?;
        if pass.node(property)?.kind == Kind::PrivateIdentifier {
            let name = pass.take(property)?;
            if !matches!(member.kind, Kind::Field | Kind::AutoAccessor) {
                return Ok(());
            }
            // Only the spelling is needed for NamedEvaluation. AddPrivate
            // resolves the identity in the initializer's captured scope.
            let constant = pass.name(name)?;
            pass.emit(Instruction::LoadConstant {
                dst: cursor.key,
                constant,
            })?;
            return Ok(());
        }
        pass.push(cursor.key, Task::Node(property))?;
    }
    Ok(())
}

fn define<H, F>(
    pass: &mut Pass<'_, H, F>,
    class: Register,
    mut cursor: Elements,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step> + Slot<lower_class_method::Step> + Slot<lower_function::Step>,
{
    let outer = pass.node(cursor.current)?;
    let is_static = outer.kind == Kind::Static;
    let member = member(pass, outer)?;
    let key = cursor.key;
    if member.kind == Kind::StaticBlock {
        cursor.completion.statics.get_or_insert(cursor.current);
        cursor.key = capture_static(pass, class, key, cursor.current)?;
    } else if member.kind != Kind::Constructor {
        let name = pass.node(member.first_child.ok_or(Fault::InvalidState)?)?;
        if !matches!(
            name.kind,
            Kind::PropertyName | Kind::String | Kind::PrivateIdentifier
        ) {
            pass.emit(Instruction::ToPropertyKey { dst: key, src: key })?;
        }
        if member.kind != Kind::Field {
            if name.kind == Kind::PrivateIdentifier {
                cursor.methods.get_or_insert(cursor.current);
            } else {
                let object = if is_static { class } else { pass.after(class)? };
                Home::Public { object, key }.define(pass, member, name)?;
            }
        }
        if matches!(member.kind, Kind::Field | Kind::AutoAccessor) {
            if is_static {
                // Keep the key below any scratch registers used by later
                // elements until static initialization starts.
                cursor.completion.statics.get_or_insert(cursor.current);
                cursor.key = pass.after(key)?;
                if needs_initializer(member, name) {
                    let field = outer.first_child.ok_or(Fault::InvalidState)?;
                    cursor.key = capture_static(pass, class, cursor.key, field)?;
                }
            } else {
                let function =
                    pass.defer(Register(0), Step(Operation::Initializer(cursor.current)))?;
                pass.emit(Instruction::AddField {
                    class,
                    key,
                    function,
                })?;
            }
        }
    }
    if let Some(next) = outer.next {
        cursor.current = next;
        pass.push(class, Step(Operation::Element(cursor)))?;
    } else {
        if let Some(first) = cursor.methods {
            private_methods(pass, class, first)?;
        }
        if cursor.private_scope {
            pass.emit(Instruction::LeaveScope)?;
        }
        cursor.completion.start(pass, class, cursor.key)?;
    }
    Ok(())
}

/// Once computed names have succeeded, register every private method
/// and accessor in the class scope before any static initializer runs.
fn private_methods<H, F>(
    pass: &mut Pass<'_, H, F>,
    class: Register,
    first: Id,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<lower_class_method::Step> + Slot<lower_function::Step>,
{
    let mut next = Some(first);
    while let Some(id) = next {
        pass.charge(1)?;
        let outer = pass.node(id)?;
        next = outer.next;
        let is_static = outer.kind == Kind::Static;
        let member = member(pass, outer)?;
        if !matches!(
            member.kind,
            Kind::Method | Kind::Getter | Kind::Setter | Kind::AutoAccessor
        ) {
            continue;
        }
        let key = pass.node(member.first_child.ok_or(Fault::InvalidState)?)?;
        if key.kind == Kind::PrivateIdentifier {
            let name = pass.name(key)?;
            Home::Private {
                class,
                name,
                is_static,
            }
            .define(pass, member, key)?;
        }
    }
    Ok(())
}

/// Keep the closure in the same lexical environment as the class, even
/// when a separate private scope closes before binding initialization.
fn capture_static<H, F>(
    pass: &mut Pass<'_, H, F>,
    class: Register,
    dst: Register,
    body: Id,
) -> Result<Register, Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    let function = pass.defer(Register(0), Step(Operation::Initializer(body)))?;
    pass.emit(Instruction::StaticInitializer {
        dst,
        class,
        function,
    })?;
    pass.after(dst)
}

/// Once the inner class binding is initialized, run static fields and
/// blocks in source order. Only then can a declaration publish its result.
fn statics<H, F>(
    pass: &mut Pass<'_, H, F>,
    class: Register,
    first: Id,
    scratch: Register,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    let prototype = pass.after(class)?;
    let mut saved = pass.after(prototype)?;
    let mut next = Some(first);
    while let Some(id) = next {
        pass.charge(1)?;
        let outer = pass.node(id)?;
        next = outer.next;
        let field = if outer.kind == Kind::Static {
            let node = pass.node(outer.first_child.ok_or(Fault::InvalidState)?)?;
            if !matches!(node.kind, Kind::Field | Kind::AutoAccessor) {
                continue;
            }
            let key = saved;
            saved = pass.after(saved)?;
            let name = pass.node(node.first_child.ok_or(Fault::InvalidState)?)?;
            if !needs_initializer(node, name) {
                pass.load(scratch, Constant::Undefined)?;
                pass.emit(Instruction::DefineProperty {
                    object: class,
                    key,
                    value: scratch,
                })?;
                continue;
            }
            Some(key)
        } else if outer.kind == Kind::StaticBlock {
            None
        } else {
            continue;
        };
        pass.emit(Instruction::Move {
            dst: scratch,
            src: saved,
        })?;
        saved = pass.after(saved)?;
        let receiver = pass.after(scratch)?;
        pass.emit(Instruction::Move {
            dst: receiver,
            src: class,
        })?;
        if let Some(key) = field {
            let dst = pass.after(receiver)?;
            pass.emit(Instruction::Move { dst, src: key })?;
        }
        pass.emit(Instruction::Call {
            dst: scratch,
            callee: scratch,
            count: u32::from(field.is_some()),
        })?;
    }
    if saved != scratch {
        return Err(Fault::InvalidState);
    }
    Ok(())
}

/// Synthetic functions bind their own this and new.target. A block also
/// has an independent variable scope. Only a field receives its saved key.
fn initializer<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    id: Id,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task> + Slot<Step>,
{
    let node = pass.node(id)?;
    let child = node.first_child.ok_or(Fault::InvalidState)?;
    let entry = pass.current();
    if node.kind == Kind::StaticBlock {
        pass.push(
            dst,
            Step(Operation::EndInitializer(FunctionKind::Method, entry)),
        )?;
        pass.emit(Instruction::EnterBody {
            parameter_expressions: false,
        })?;
        return pass.push(dst, Task::FunctionBody(child, false));
    }
    pass.push(
        dst,
        Step(Operation::EndInitializer(FunctionKind::Initializer, entry)),
    )?;
    let key = pass.after(dst)?;
    let value = pass.after(key)?;
    pass.emit(Instruction::This { dst })?;
    pass.emit(Instruction::Argument { dst: key, index: 0 })?;
    let property = pass.node(child)?;
    let add = if property.kind == Kind::PrivateIdentifier || node.kind == Kind::AutoAccessor {
        let name = if node.kind == Kind::AutoAccessor {
            backing_name(pass, node.span.start)?
        } else {
            pass.name(property)?
        };
        Instruction::AddPrivate {
            object: dst,
            name,
            value,
        }
    } else {
        Instruction::DefineProperty {
            object: dst,
            key,
            value,
        }
    };
    pass.push(dst, Task::Emit(add))?;
    if let Some(expr) = property.next {
        pass.push(value, Task::Computed(expr, key))
    } else {
        pass.load(value, Constant::Undefined)
    }
}

fn member<H, F>(pass: &Pass<'_, H, F>, outer: Node) -> Result<Node, Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    if outer.kind == Kind::Static {
        pass.node(outer.first_child.ok_or(Fault::InvalidState)?)
    } else {
        Ok(outer)
    }
}

/// Only an ordinary, uninitialized public static field needs no closure.
fn needs_initializer(field: Node, key: Node) -> bool {
    key.next.is_some() || key.kind == Kind::PrivateIdentifier || field.kind == Kind::AutoAccessor
}
