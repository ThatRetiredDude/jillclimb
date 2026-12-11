//! Declaration early errors on a postorder tree with resolved cover grammars.

#![no_std]

use core::convert::Infallible;

use jillclimb_lexer::identifier_chars;
use jillclimb_parse_core::ParseError;
use jillclimb_policy::{Budget, Cancellation, Fault, Resource};
use jillclimb_syntax::{Id, Kind, Legacy, Node};

/// Synchronous name checks can stop the meter or report syntax errors.
/// Host payloads belong only to the resolver boundary.
type NameError = ParseError<Infallible>;

struct Scopes<'a, H> {
    host: &'a H,
    budget: &'a mut Budget,
    source: &'a str,
    nodes: &'a mut [Node],
}

impl<'a, H: Cancellation> Scopes<'a, H> {
    fn check<E>(
        &mut self,
        private: impl Fn(&mut Budget, &str) -> Result<bool, Fault<E>>,
    ) -> Result<(), ParseError<E>> {
        let declarations = self.collect().map_err(ParseError::widen)?;
        if declarations.deferred {
            for index in 0..self.nodes.len() {
                if let Some((node, name)) = self
                    .reference(index, declarations.blocks)
                    .map_err(ParseError::widen)?
                    && !private(self.budget, name)?
                {
                    return Err(syntax(node));
                }
            }
        }
        self.finish(&declarations).map_err(ParseError::widen)
    }

    fn collect(&mut self) -> Result<Declarations, NameError> {
        let root =
            Id::new(self.nodes.len().checked_sub(1).ok_or_else(invalid)?).ok_or_else(invalid)?;
        let module = self.node(root)?.kind == Kind::Module;
        let mut deferred = false;
        let mut blocks = false;
        // Var conflicts, Annex B and private references depend on declarations
        // anywhere in the enclosing scope, including those later in the source.
        for i in 0..self.nodes.len() {
            let id = Id::new(i).ok_or_else(invalid)?;
            let kind = self.node(id)?.kind;
            if !matches!(kind, Kind::BindingIdentifier | Kind::PrivateIdentifier) {
                continue;
            }
            match self.declaration(id)? {
                Some((_, Binding::Var)) => deferred = true,
                Some((scope, binding)) => {
                    blocks |= binding == Binding::LegacyFunction;
                    self.declare(id, scope, binding)?;
                }
                None => deferred |= kind == Kind::PrivateIdentifier,
            }
        }
        Ok(Declarations {
            module: module.then_some(root),
            deferred,
            blocks,
        })
    }

    /// Only an unresolved private name can invoke the caller of direct eval.
    fn reference(
        &mut self,
        index: usize,
        blocks: bool,
    ) -> Result<Option<(Node, &'a str)>, NameError> {
        let id = Id::new(index).ok_or_else(invalid)?;
        let node = self.node(id)?;
        if node.kind == Kind::BindingIdentifier
            && let Some((scope, Binding::Var)) = self.declaration(id)?
        {
            self.check_var(id, scope, blocks)?;
        } else if node.kind == Kind::PrivateIdentifier
            && self.private_declaration(id, node)?.is_none()
            && let Some(name) = self.outer_private(node)?
        {
            return Ok(Some((node, name)));
        }
        Ok(None)
    }

    fn finish(&mut self, declarations: &Declarations) -> Result<(), NameError> {
        if declarations.blocks {
            // The script's explicit variables are known now, including
            // declarations nested in later statements.
            for i in 0..self.nodes.len() {
                let id = Id::new(i).ok_or_else(invalid)?;
                let node = self.node(id)?;
                if node.kind == Kind::FunctionDeclaration {
                    self.block_function(id, node)?;
                }
            }
        }
        if let Some(root) = declarations.module {
            let mut item = self.node(root)?.first_child;
            while let Some(id) = item {
                let node = self.node(id)?;
                if node.kind == Kind::Export {
                    self.check_export(root, node)?;
                }
                item = node.next;
            }
        }
        Ok(())
    }

    /// A catch parameter and the block it guards share a name check. The
    /// same applies to the parameters and top-level body of a function.
    fn scope(&mut self, from: Id) -> Result<Id, NameError> {
        let mut current = self.node(from)?.parent;
        while let Some(id) = current {
            let node = self.node(id)?;
            if node.kind == Kind::Block {
                let parent = node.parent.ok_or_else(invalid)?;
                let kind = self.node(parent)?.kind;
                if kind == Kind::Catch || is_body(kind) {
                    return Ok(parent);
                }
                return Ok(id);
            }
            if matches!(
                node.kind,
                Kind::Script
                    | Kind::Module
                    | Kind::Switch
                    | Kind::For
                    | Kind::ForIn
                    | Kind::ForOf
                    | Kind::ForAwaitOf
            ) || is_body(node.kind)
            {
                return Ok(id);
            }
            current = node.parent;
        }
        Err(invalid())
    }

    /// `BindingIdentifier` leaves exclude property names, references and the
    /// assignment-target forms of destructuring patterns.
    fn declaration(&mut self, id: Id) -> Result<Option<(Id, Binding)>, NameError> {
        let key = self.node(id)?;
        if key.kind == Kind::PrivateIdentifier {
            return self.private_declaration(id, key);
        }
        let mut current = key.parent;
        while let Some(owner) = current {
            let node = self.node(owner)?;
            let kind = node.kind;
            let binding = if kind == Kind::Var {
                Binding::Var
            } else if matches!(
                kind,
                Kind::Let | Kind::Const | Kind::Using | Kind::AwaitUsing
            ) {
                Binding::Lexical
            } else if matches!(
                kind,
                Kind::Import | Kind::SourceImport | Kind::DeferredImport | Kind::ClassDeclaration
            ) {
                Binding::Unique
            } else if kind == Kind::Parameters {
                Binding::Parameter(owner)
            } else if kind == Kind::Catch {
                // Annex B allows a simple catch identifier to shadow var.
                let binding = if node.first_child == Some(id) {
                    Binding::SimpleCatch
                } else {
                    Binding::Unique
                };
                return Ok(Some((owner, binding)));
            } else if matches!(
                kind,
                Kind::FunctionDeclaration
                    | Kind::GeneratorDeclaration
                    | Kind::AsyncFunctionDeclaration
                    | Kind::AsyncGeneratorDeclaration
            ) {
                let scope = self.scope(owner)?;
                let container = self.node(scope)?;
                let binding = if container.kind == Kind::Script || is_body(container.kind) {
                    Binding::VarFunction
                } else if container.kind != Kind::Module
                    && !container.strict
                    && kind == Kind::FunctionDeclaration
                {
                    Binding::LegacyFunction
                } else {
                    Binding::Unique
                };
                return Ok(Some((scope, binding)));
            } else if matches!(
                kind,
                Kind::ClassExpression
                    | Kind::FunctionExpression
                    | Kind::GeneratorExpression
                    | Kind::AsyncFunctionExpression
                    | Kind::AsyncGeneratorExpression
            ) {
                // Named expressions bind their names in a separate environment.
                return Ok(None);
            } else if matches!(
                kind,
                Kind::Binding
                    | Kind::NamedImport
                    | Kind::NamespaceImport
                    | Kind::Rest
                    | Kind::DefaultValue
                    | Kind::Property
                    | Kind::Shorthand
                    | Kind::ArrayBinding
                    | Kind::ObjectBinding
            ) {
                current = node.parent;
                continue;
            } else {
                return Err(invalid());
            };
            return Ok(Some((self.scope(owner)?, binding)));
        }
        Err(invalid())
    }

    fn private_declaration(
        &mut self,
        id: Id,
        key: Node,
    ) -> Result<Option<(Id, Binding)>, NameError> {
        let node = self.node(key.parent.ok_or_else(invalid)?)?;
        let first = node.first_child == Some(id);
        if first
            && matches!(
                node.kind,
                Kind::Method | Kind::Getter | Kind::Setter | Kind::Field
            )
        {
            let mut scope = node.parent.ok_or_else(invalid)?;
            let mut owner = self.node(scope)?;
            let is_static = owner.kind == Kind::Static;
            if is_static {
                scope = owner.parent.ok_or_else(invalid)?;
                owner = self.node(scope)?;
            }
            if owner.kind != Kind::ClassBody {
                return Err(invalid());
            }
            let binding = if matches!(node.kind, Kind::Getter | Kind::Setter) {
                Binding::Accessor {
                    setter: node.kind == Kind::Setter,
                    is_static,
                }
            } else {
                Binding::Unique
            };
            return Ok(Some((scope, binding)));
        }
        let operator = node.token.text(self.source);
        let membership = node.kind == Kind::Binary && first && operator == Some("in");
        let access = matches!(node.kind, Kind::Member | Kind::OptionalMember)
            && !first
            && matches!(operator, Some("." | "?."));
        if membership || access {
            Ok(None)
        } else {
            Err(syntax(key))
        }
    }

    // Only ClassBody introduces private names. The extends expression sees
    // enclosing class bodies, but cannot refer to its own declarations.
    fn outer_private(&mut self, key: Node) -> Result<Option<&'a str>, NameError> {
        let name = self.name(key)?;
        let mut parent = key.parent;
        while let Some(id) = parent {
            let node = self.node(id)?;
            if node.kind == Kind::ClassBody
                && matches!(self.entry(id, name, None)?, Entry::Occupied(..))
            {
                return Ok(None);
            }
            parent = node.parent;
        }
        Ok(Some(name))
    }

    fn declare(&mut self, id: Id, scope: Id, kind: Binding) -> Result<(), NameError> {
        let node = self.node(id)?;
        let name = self.name(node)?;
        if kind == Binding::Lexical && identifier_chars(name).eq("let".chars()) {
            return Err(syntax(node));
        }
        match self.entry(scope, name, Some(kind))? {
            Entry::Vacant(slot) => self.store(slot, id),
            Entry::Occupied(slot, other) => {
                if kind == other {
                    if kind == Binding::VarFunction {
                        // Script and function bodies instantiate only the last
                        // definition of each name, in that definition's order.
                        let previous = self.node(slot)?.scratch.ok_or_else(invalid)?;
                        let function = self.node(previous)?.parent.ok_or_else(invalid)?;
                        self.annotate(function, Legacy::Overridden)?;
                        return self.store(slot, id);
                    }
                    if kind == Binding::LegacyFunction {
                        // They share one binding. Only the first declaration
                        // needs to instantiate it.
                        self.annotate(node.parent.ok_or_else(invalid)?, Legacy::RepeatedFunction)?;
                        return self.store(slot, id);
                    }
                    if let Binding::Parameter(list) = kind
                        && self.allows_duplicates(scope, list)?
                    {
                        return Ok(());
                    }
                }
                Err(syntax(node))
            }
        }
    }

    fn allows_duplicates(&mut self, scope: Id, list: Id) -> Result<bool, NameError> {
        let function = self.node(scope)?;
        let parameters = self.node(list)?;
        let body = self.node(parameters.next.ok_or_else(invalid)?)?;
        if function.strict || body.strict || matches!(function.kind, Kind::Arrow | Kind::AsyncArrow)
        {
            return Ok(false);
        }
        let parent = self.node(function.parent.ok_or_else(invalid)?)?;
        if matches!(
            parent.kind,
            Kind::Method | Kind::Getter | Kind::Setter | Kind::Constructor
        ) {
            return Ok(false);
        }
        let mut parameter = parameters.first_child;
        while let Some(id) = parameter {
            let node = self.node(id)?;
            if node.kind != Kind::BindingIdentifier {
                return Ok(false);
            }
            parameter = node.next;
        }
        Ok(true)
    }

    fn check_var(&mut self, id: Id, mut scope: Id, blocks: bool) -> Result<(), NameError> {
        let node = self.node(id)?;
        let name = self.name(node)?;
        loop {
            let container = self.node(scope)?.kind;
            match self.entry(scope, name, None)? {
                Entry::Occupied(
                    _,
                    Binding::Lexical | Binding::Unique | Binding::LegacyFunction,
                ) => {
                    return Err(syntax(node));
                }
                Entry::Occupied(
                    _,
                    Binding::Parameter(_)
                    | Binding::SimpleCatch
                    | Binding::Var
                    | Binding::VarFunction,
                ) => {}
                Entry::Occupied(_, Binding::Accessor { .. }) => return Err(invalid()),
                Entry::Vacant(slot) => {
                    if container == Kind::Module || (container == Kind::Script && blocks) {
                        self.store(slot, id)?;
                    }
                }
            }
            if is_body(container) || matches!(container, Kind::Module | Kind::Script) {
                return Ok(());
            }
            scope = self.scope(scope)?;
        }
    }

    /// Annex B.3.2 tests whether replacing this direct declaration by a var
    /// would be free of early errors. B.3.3 supplies a block for an if clause.
    fn block_function(&mut self, id: Id, node: Node) -> Result<(), NameError> {
        let mut parent = self.node(node.parent.ok_or_else(invalid)?)?;
        while parent.kind == Kind::Label {
            parent = self.node(parent.parent.ok_or_else(invalid)?)?;
        }
        if parent.strict || !matches!(parent.kind, Kind::Block | Kind::Case | Kind::Default) {
            return Ok(());
        }
        let block = self.scope(id)?;
        let mut scope = block;
        if parent.kind == Kind::Block && is_body(self.node(scope)?.kind) {
            return Ok(());
        }
        let binding = node.first_child.ok_or_else(invalid)?;
        let key = self.node(binding)?;
        let name = self.name(key)?;
        loop {
            let entry = self.entry(scope, name, None)?;
            if let Entry::Occupied(_, kind) = entry
                && !matches!(
                    kind,
                    Binding::SimpleCatch | Binding::VarFunction | Binding::Var
                )
                && !(scope == block && kind == Binding::LegacyFunction)
            {
                // This also excludes formal parameters (§10.2.11).
                return Ok(());
            }
            let container = self.node(scope)?.kind;
            if container == Kind::Script {
                if node.legacy.repeated() {
                    return self.annotate(id, Legacy::RepeatedVar);
                }
                if matches!(entry, Entry::Occupied(..)) {
                    return self.annotate(id, Legacy::ExistingVar);
                }
                self.annotate(scope, Legacy::GlobalVar)?;
                return self.annotate(id, Legacy::GlobalVar);
            }
            if container.is_function() {
                let legacy = if node.legacy.repeated() {
                    Legacy::RepeatedVar
                } else {
                    Legacy::BodyVar
                };
                return self.annotate(id, legacy);
            }
            scope = self.scope(scope)?;
        }
    }

    fn annotate(&mut self, id: Id, legacy: Legacy) -> Result<(), NameError> {
        self.nodes.get_mut(id.index()).ok_or_else(invalid)?.legacy = legacy;
        Ok(())
    }

    fn check_export(&mut self, root: Id, export: Node) -> Result<(), NameError> {
        let mut child = export.first_child;
        while let Some(id) = child {
            let node = self.node(id)?;
            if node.kind == Kind::String {
                // A re-export with a FromClause is resolved during linking.
                return Ok(());
            }
            child = node.next;
        }
        child = export.first_child;
        while let Some(id) = child {
            let node = self.node(id)?;
            if node.kind == Kind::NamedExport {
                let name = self.name(node)?;
                if matches!(self.entry(root, name, None)?, Entry::Vacant(_)) {
                    return Err(syntax(node));
                }
            }
            child = node.next;
        }
        Ok(())
    }

    /// Open addressing over scratch slots. Only binding leaves are stored,
    /// so a valid tree always has spare slots. Collisions require exact
    /// scope and name equality and are individually charged.
    fn entry(
        &mut self,
        scope: Id,
        name: &str,
        inserting: Option<Binding>,
    ) -> Result<Entry, NameError> {
        self.charge(name.len())?;
        let mut hash = scope.index();
        for ch in identifier_chars(name) {
            let point = usize::try_from(u32::from(ch)).map_err(|_| invalid())?;
            // FNV-1a mixing is defined modulo the word size.
            hash = (hash ^ point).wrapping_mul(0x100_0000_01b3);
        }
        let len = self.nodes.len();
        let mut slot = hash.checked_rem(len).ok_or_else(invalid)?;
        for _ in 0..len {
            let index = Id::new(slot).ok_or_else(invalid)?;
            let Some(id) = self.node(index)?.scratch else {
                return Ok(Entry::Vacant(index));
            };
            let node = self.node(id)?;
            let other = self.name(node)?;
            self.charge(name.len())?;
            if identifier_chars(other).eq(identifier_chars(name)) {
                let (bound, kind) = self.declaration(id)?.ok_or_else(invalid)?;
                // A var is stored only at the program root, even if declared
                // in a nested statement. Its occurrence is not a block local.
                let same_scope = if kind == Binding::Var {
                    matches!(self.node(scope)?.kind, Kind::Script | Kind::Module)
                } else {
                    scope == bound
                };
                if same_scope && !inserting.is_some_and(|new| new.keep_both(kind)) {
                    return Ok(Entry::Occupied(index, kind));
                }
            }
            slot = slot.checked_add(1).ok_or_else(invalid)?;
            if slot == len {
                slot = 0;
            }
        }
        Err(invalid())
    }

    fn store(&mut self, slot: Id, id: Id) -> Result<(), NameError> {
        self.nodes
            .get_mut(slot.index())
            .ok_or_else(invalid)?
            .scratch = Some(id);
        Ok(())
    }

    fn node(&mut self, id: Id) -> Result<Node, NameError> {
        self.charge(1)?;
        let node = self.nodes.get(id.index()).ok_or_else(invalid)?;
        // Every parent and sibling traversal must advance, even if a link
        // invariant was broken and the work quota is disabled.
        if node.parent.is_some_and(|parent| parent <= id)
            || node.next.is_some_and(|next| next <= id)
        {
            return Err(invalid());
        }
        Ok(*node)
    }

    fn name(&mut self, node: Node) -> Result<&'a str, NameError> {
        let name = node.token.text(self.source).ok_or_else(invalid)?;
        self.charge(name.len())?;
        Ok(name)
    }

    fn charge(&mut self, amount: usize) -> Result<(), NameError> {
        self.budget
            .spend(self.host, Resource::ParseWork, amount)
            .map_err(ParseError::from)
    }
}

struct Declarations {
    module: Option<Id>,
    deferred: bool,
    blocks: bool,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Binding {
    Lexical,
    Unique,
    LegacyFunction,
    VarFunction,
    Parameter(Id),
    SimpleCatch,
    Var,
    Accessor { setter: bool, is_static: bool },
}

impl Binding {
    /// Skip these earlier entries only on insertion. A parameter must
    /// remain first for Annex B checks, and a third accessor must conflict.
    fn keep_both(self, earlier: Self) -> bool {
        match self {
            Self::VarFunction => matches!(earlier, Self::Parameter(_)),
            Self::Accessor { setter, is_static } => {
                earlier
                    == Self::Accessor {
                        setter: !setter,
                        is_static,
                    }
            }
            Self::Lexical
            | Self::Unique
            | Self::LegacyFunction
            | Self::Parameter(_)
            | Self::SimpleCatch
            | Self::Var => false,
        }
    }
}

enum Entry {
    Vacant(Id),
    Occupied(Id, Binding),
}

/// Name equality uses the decoded `IdentifierName` without normalization.
/// Reserve the cleanup work before writing any temporary table entries.
pub fn check<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    nodes: &mut [Node],
) -> Result<(), ParseError<Infallible>>
where
    H: Cancellation,
{
    check_in(host, budget, source, nodes, |_, _| Ok(false))
}

/// Consult the caller of a direct eval only for free private names.
pub fn check_in<H, E>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    nodes: &mut [Node],
    private: impl Fn(&mut Budget, &str) -> Result<bool, Fault<E>>,
) -> Result<(), ParseError<E>>
where
    H: Cancellation,
{
    budget.spend(host, Resource::ParseWork, nodes.len())?;
    let result = Scopes {
        host,
        budget,
        source,
        nodes,
    }
    .check(private);
    for node in nodes {
        node.scratch = None;
        if result.is_err() && (node.kind.is_function() || node.kind == Kind::Script) {
            node.legacy = Legacy::None;
        }
    }
    result
}

const fn is_body(kind: Kind) -> bool {
    kind.is_function() || matches!(kind, Kind::StaticBlock)
}

const fn invalid<E>() -> ParseError<E> {
    ParseError::Fault(Fault::InvalidState)
}

fn syntax<E>(node: Node) -> ParseError<E> {
    ParseError::Syntax(usize::try_from(node.token.start).unwrap_or(usize::MAX))
}
