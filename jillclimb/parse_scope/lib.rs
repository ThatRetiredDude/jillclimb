//! Declaration early errors on a postorder tree with resolved cover grammars.

#![no_std]
#![forbid(unsafe_code)]

use lexer::identifier_chars;
use parse_core::ParseError;
use policy::{Budget, Fault, Host, Resource};
use syntax::{Id, Kind, Node};

struct Scopes<'a, H> {
    host: &'a H,
    budget: &'a mut Budget,
    source: &'a str,
    nodes: &'a mut [Node],
}

impl<'a, H: Host> Scopes<'a, H> {
    fn check(&mut self) -> Result<(), ParseError<H::Error>> {
        let root =
            Id::new(self.nodes.len().checked_sub(1).ok_or_else(invalid)?).ok_or_else(invalid)?;
        let module = self.node(root)?.kind == Kind::Module;
        let mut has_var = false;
        // Populate lexical scopes first. VarDeclaredNames includes declarations
        // inside nested statements regardless of their order in the source.
        for i in 0..self.nodes.len() {
            let id = Id::new(i).ok_or_else(invalid)?;
            if self.node(id)?.kind != Kind::BindingIdentifier {
                continue;
            }
            if let Some((scope, kind)) = self.declaration(id)? {
                if kind == Binding::Var {
                    has_var = true;
                } else {
                    self.declare(id, scope, kind)?;
                }
            }
        }
        if has_var {
            for i in 0..self.nodes.len() {
                let id = Id::new(i).ok_or_else(invalid)?;
                if self.node(id)?.kind == Kind::BindingIdentifier
                    && let Some((scope, Binding::Var)) = self.declaration(id)?
                {
                    self.check_var(id, scope)?;
                }
            }
        }
        if module {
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
    fn scope(&mut self, from: Id) -> Result<Id, ParseError<H::Error>> {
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
    fn declaration(&mut self, id: Id) -> Result<Option<(Id, Binding)>, ParseError<H::Error>> {
        let mut current = self.node(id)?.parent;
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
            } else if matches!(kind, Kind::Import | Kind::ClassDeclaration) {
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
                // Annex B treats a bare if-clause function as a block of its own.
                if self.node(node.parent.ok_or_else(invalid)?)?.kind == Kind::If {
                    return Ok(None);
                }
                let scope = self.scope(owner)?;
                let container = self.node(scope)?;
                let binding = if container.kind == Kind::Script || is_body(container.kind) {
                    Binding::Var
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

    fn declare(&mut self, id: Id, scope: Id, kind: Binding) -> Result<(), ParseError<H::Error>> {
        let node = self.node(id)?;
        let name = self.name(node)?;
        if kind == Binding::Lexical && identifier_chars(name).eq("let".chars()) {
            return Err(syntax(node));
        }
        match self.entry(scope, name)? {
            Entry::Vacant(slot) => self.store(slot, id),
            Entry::Occupied(other) => {
                if kind == other {
                    if kind == Binding::LegacyFunction {
                        return Ok(());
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

    fn allows_duplicates(&mut self, scope: Id, list: Id) -> Result<bool, ParseError<H::Error>> {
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

    fn check_var(&mut self, id: Id, mut scope: Id) -> Result<(), ParseError<H::Error>> {
        let node = self.node(id)?;
        let name = self.name(node)?;
        loop {
            let container = self.node(scope)?.kind;
            match self.entry(scope, name)? {
                Entry::Occupied(Binding::Lexical | Binding::Unique | Binding::LegacyFunction) => {
                    return Err(syntax(node));
                }
                Entry::Occupied(Binding::Parameter(_) | Binding::SimpleCatch | Binding::Var) => {}
                Entry::Vacant(slot) => {
                    // Only a module's vars need storage, to resolve its exports.
                    if container == Kind::Module {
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

    fn check_export(&mut self, root: Id, export: Node) -> Result<(), ParseError<H::Error>> {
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
                if matches!(self.entry(root, name)?, Entry::Vacant(_)) {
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
    fn entry(&mut self, scope: Id, name: &str) -> Result<Entry, ParseError<H::Error>> {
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
                // A var is stored only at the module root, even if declared
                // in a nested statement. Its occurrence is not a block local.
                let same_scope = if kind == Binding::Var {
                    self.node(scope)?.kind == Kind::Module
                } else {
                    scope == bound
                };
                if same_scope {
                    return Ok(Entry::Occupied(kind));
                }
            }
            slot = slot.checked_add(1).ok_or_else(invalid)?;
            if slot == len {
                slot = 0;
            }
        }
        Err(invalid())
    }

    fn store(&mut self, slot: Id, id: Id) -> Result<(), ParseError<H::Error>> {
        self.nodes
            .get_mut(slot.index())
            .ok_or_else(invalid)?
            .scratch = Some(id);
        Ok(())
    }

    fn node(&mut self, id: Id) -> Result<Node, ParseError<H::Error>> {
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

    fn name(&mut self, node: Node) -> Result<&'a str, ParseError<H::Error>> {
        let name = node.token.text(self.source).ok_or_else(invalid)?;
        self.charge(name.len())?;
        Ok(name)
    }

    fn charge(&mut self, amount: usize) -> Result<(), ParseError<H::Error>> {
        self.budget
            .charge(self.host, Resource::ParseWork, amount)
            .map_err(ParseError::Fault)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Binding {
    Lexical,
    Unique,
    LegacyFunction,
    Parameter(Id),
    SimpleCatch,
    Var,
}

enum Entry {
    Vacant(Id),
    Occupied(Binding),
}

/// Name equality uses the decoded `IdentifierName` without normalization.
/// Reserve the cleanup work before writing any temporary table entries.
pub fn check<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    nodes: &mut [Node],
) -> Result<(), ParseError<H::Error>>
where
    H: Host,
{
    budget.charge(host, Resource::ParseWork, nodes.len())?;
    let result = Scopes {
        host,
        budget,
        source,
        nodes,
    }
    .check();
    for node in nodes {
        node.scratch = None;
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
