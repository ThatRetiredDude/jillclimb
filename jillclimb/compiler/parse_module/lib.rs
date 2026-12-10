//! Static import and export declarations in a module body (ECMA-262 §16.2).

#![no_std]

use core::convert::Infallible;

use jillclimb_lexer::{Kind as TokenKind, Token};
use jillclimb_parse_core::{Action, Error, Form, Mark, ParseError, Reader, Rule, span};
use jillclimb_parse_name::units;
use jillclimb_policy::{Budget, Cancellation, Resource};
use jillclimb_syntax::{Id, Kind, Node, Span};

/// Resumes after each emitted node or delegated declaration or expression.
#[derive(Clone, Copy, Debug)]
pub struct State {
    mark: Mark,
    item: Kind,
    needs_from: bool,
    stage: Stage,
}

impl State {
    pub fn new(rule: Rule) -> Self {
        Self {
            mark: Mark::default(),
            item: Kind::Empty,
            needs_from: false,
            stage: if rule == Rule::ModuleItem {
                Stage::Start
            } else {
                Stage::Invalid
            },
        }
    }

    pub fn step(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        match self.stage {
            Stage::Start => {
                self.mark = reader.mark()?;
                let token = reader.bump()?;
                if !reader.context.module {
                    return Err(Error::Syntax(token.start));
                }
                match token.raw {
                    "import" => self.import(reader)?,
                    "export" => return self.export(reader),
                    _ => return Err(Error::Syntax(token.start)),
                }
            }
            Stage::Imports => {
                let mark = reader.mark()?;
                if reader.eat("*")? {
                    reader.expect("as")?;
                    let name = reader.bump()?;
                    binding(reader, name)?;
                    self.stage = Stage::Namespace(mark);
                } else {
                    reader.expect("{")?;
                    self.stage = Stage::List(List::Imports);
                }
            }
            Stage::Namespace(mark) => {
                reader.emit(Kind::NamespaceImport, mark, Span::default())?;
                self.stage = Stage::From;
            }
            Stage::List(list) => {
                if reader.eat("}")? {
                    self.stage = match list {
                        List::Imports => Stage::From,
                        List::Exports if self.needs_from || reader.peek()?.raw == "from" => {
                            Stage::From
                        }
                        List::Exports | List::Attributes => Stage::End,
                    };
                } else {
                    self.entry(reader, list)?;
                }
            }
            Stage::Entry(list, mark, name) => {
                let kind = match list {
                    List::Imports => Kind::NamedImport,
                    List::Exports => Kind::NamedExport,
                    List::Attributes => Kind::ImportAttribute,
                };
                reader.emit(kind, mark, name)?;
                if reader.peek()?.raw != "}" {
                    reader.expect(",")?;
                }
                self.stage = Stage::List(list);
            }
            Stage::From => {
                reader.expect("from")?;
                string(reader)?;
                self.stage = if self.item == Kind::SourceImport {
                    Stage::End
                } else {
                    Stage::Attributes
                };
            }
            Stage::Attributes => {
                if reader.eat("with")? {
                    reader.expect("{")?;
                    self.stage = Stage::List(List::Attributes);
                } else {
                    self.stage = Stage::End;
                }
            }
            Stage::End => {
                reader.semicolon()?;
                return self.finish(reader, Span::default());
            }
            Stage::Declaration => return self.finish(reader, Span::default()),
            Stage::Default(name, expression) => {
                if expression {
                    reader.semicolon()?;
                }
                return self.finish(reader, name);
            }
            Stage::Invalid => return Err(Error::InvalidState),
        }
        Ok(Action::Next)
    }

    fn import(&mut self, reader: &mut Reader<'_, '_>) -> Result<(), Error> {
        self.item = Kind::Import;
        let first = reader.peek()?;
        if first.kind == TokenKind::String {
            string(reader)?;
            self.stage = Stage::Attributes;
        } else if first.kind == TokenKind::Identifier {
            reader.bump()?;
            let next = reader.peek()?;
            // Both context words remain valid default bindings. In
            // `import source from from "m"` the binding is named "from".
            if first.raw == "source"
                && next.kind == TokenKind::Identifier
                && (next.raw != "from" || reader.lookahead()?.raw == "from")
            {
                self.item = Kind::SourceImport;
                reader.bump()?;
                binding(reader, next)?;
                self.stage = Stage::From;
            } else if first.raw == "defer" && next.raw == "*" {
                self.item = Kind::DeferredImport;
                self.stage = Stage::Imports;
            } else {
                binding(reader, first)?;
                self.stage = if reader.eat(",")? {
                    Stage::Imports
                } else {
                    Stage::From
                };
            }
        } else {
            self.stage = Stage::Imports;
        }
        Ok(())
    }

    fn export(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        if reader.eat("*")? {
            self.item = Kind::StarExport;
            if reader.eat("as")? {
                let name = module_name(reader)?;
                reader.leaf(Kind::ModuleName, name)?;
            }
            self.stage = Stage::From;
            return Ok(Action::Next);
        }
        if reader.eat("{")? {
            self.item = Kind::Export;
            self.stage = Stage::List(List::Exports);
            return Ok(Action::Next);
        }
        let default = reader.peek()?;
        let form = if reader.eat("default")? {
            self.item = Kind::ExportDefault;
            self.stage = Stage::Default(span(default)?, false);
            Form::Default
        } else {
            self.item = Kind::ExportDeclaration;
            self.stage = Stage::Declaration;
            Form::Declaration
        };
        let first = reader.peek()?;
        let rule = match first.raw {
            "class" => Rule::Class(form),
            "function" => Rule::Function(form),
            "async" if async_function(reader)? => Rule::Function(form),
            "var" | "let" | "const" if form == Form::Declaration => Rule::Item,
            _ if form == Form::Default => {
                self.stage = Stage::Default(span(default)?, true);
                Rule::Expression {
                    min: 1,
                    allow_in: true,
                }
            }
            _ => return Err(Error::Syntax(first.start)),
        };
        Ok(Action::Call(rule))
    }

    fn entry(&mut self, reader: &mut Reader<'_, '_>, list: List) -> Result<(), Error> {
        let mark = reader.mark()?;
        let first = module_name(reader)?;
        self.stage = Stage::Entry(list, mark, span(first)?);
        match list {
            List::Imports => {
                let local = if reader.eat("as")? {
                    reader.bump()?
                } else {
                    first
                };
                binding(reader, local)?;
            }
            List::Exports => {
                // A string on the left can refer only to an export of another module.
                self.needs_from |= first.kind == TokenKind::String;
                if reader.eat("as")? {
                    let alias = module_name(reader)?;
                    reader.leaf(Kind::ModuleName, alias)?;
                }
            }
            List::Attributes => {
                reader.expect(":")?;
                string(reader)?;
            }
        }
        Ok(())
    }

    fn finish(&mut self, reader: &mut Reader<'_, '_>, token: Span) -> Result<Action, Error> {
        reader.emit(self.item, self.mark, token)?;
        self.stage = Stage::Invalid;
        Ok(Action::Done)
    }
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Start,
    Imports,
    Namespace(Mark),
    List(List),
    Entry(List, Mark, Span),
    From,
    Attributes,
    End,
    Declaration,
    Default(Span, bool),
    Invalid,
}

#[derive(Clone, Copy, Debug)]
enum List {
    Imports,
    Exports,
    Attributes,
}

/// Reuses the syntax scratch field as a name table after binding patterns
/// have been classified. Exports share one scope. Each with clause has its own.
struct Names<'a, H> {
    host: &'a H,
    budget: &'a mut Budget,
    source: &'a str,
    nodes: &'a mut [Node],
}

impl<H: Cancellation> Names<'_, H> {
    fn check(&mut self) -> Result<(), ParseError<Infallible>> {
        for index in 0..self.nodes.len() {
            self.work(1)?;
            let id = Id::new(index).ok_or(Error::Overflow)?;
            let node = self.node(id)?;
            if matches!(
                node.kind,
                Kind::NamedImport | Kind::NamedExport | Kind::ModuleName
            ) {
                let raw = node.token.text(self.source).ok_or(Error::InvalidState)?;
                if raw.starts_with(['\'', '"']) {
                    self.work(raw.len())?;
                    if char::decode_utf16(units(raw)?).any(|c| c.is_err()) {
                        return Err(syntax_error(node.token));
                    }
                }
            }
            if matches!(
                node.kind,
                Kind::ImportAttribute | Kind::ModuleName | Kind::ExportDefault
            ) || node.kind == Kind::NamedExport && node.first_child.is_none()
                || node.kind == Kind::BindingIdentifier && self.exported(id)?
            {
                self.insert(id, node)?;
            }
        }
        Ok(())
    }

    /// Recognize only the bound names of an exported declaration. Never follow
    /// initializers, computed names, parameter lists or nested bodies.
    fn exported(&mut self, mut id: Id) -> Result<bool, ParseError<Infallible>> {
        while let Some(parent) = self.node(id)?.parent {
            self.work(1)?;
            if parent <= id {
                return Err(Error::InvalidState.into());
            }
            let node = self.node(parent)?;
            if node.kind == Kind::ExportDeclaration {
                return Ok(true);
            }
            let first = matches!(
                node.kind,
                Kind::Binding
                    | Kind::DefaultValue
                    | Kind::FunctionDeclaration
                    | Kind::GeneratorDeclaration
                    | Kind::AsyncFunctionDeclaration
                    | Kind::AsyncGeneratorDeclaration
                    | Kind::ClassDeclaration
            ) && node.first_child == Some(id);
            if !first
                && !matches!(
                    node.kind,
                    Kind::ArrayBinding
                        | Kind::ObjectBinding
                        | Kind::Rest
                        | Kind::Property
                        | Kind::Shorthand
                        | Kind::Var
                        | Kind::Let
                        | Kind::Const
                )
            {
                return Ok(false);
            }
            id = parent;
        }
        Ok(false)
    }

    fn insert(&mut self, id: Id, node: Node) -> Result<(), ParseError<Infallible>> {
        let raw = node.token.text(self.source).ok_or(Error::InvalidState)?;
        self.work(raw.len())?;
        let decoded = units(raw)?;
        let scope = attribute_scope(node);
        // Polynomial hash modulo the word size. Hashes select buckets only.
        let mut hash = scope.map_or(0, Id::index);
        for unit in decoded.clone() {
            hash = hash.wrapping_mul(31).wrapping_add(usize::from(unit));
        }
        let len = self.nodes.len();
        let mut index = hash.checked_rem(len).ok_or(Error::InvalidState)?;
        for _ in 0..len {
            self.work(1)?;
            let slot = self.nodes.get_mut(index).ok_or(Error::InvalidState)?;
            let Some(previous) = slot.scratch else {
                slot.scratch = Some(id);
                return Ok(());
            };
            let other = self.node(previous)?;
            if attribute_scope(other) == scope {
                let candidate = other.token.text(self.source).ok_or(Error::InvalidState)?;
                self.work(raw.len())?;
                self.work(candidate.len())?;
                if decoded.clone().eq(units(candidate)?) {
                    return Err(syntax_error(node.token));
                }
            }
            index = index.checked_add(1).ok_or(Error::Overflow)?;
            if index == len {
                index = 0;
            }
        }
        Err(Error::InvalidState.into())
    }

    fn node(&self, id: Id) -> Result<Node, Error> {
        self.nodes
            .get(id.index())
            .copied()
            .ok_or(Error::InvalidState)
    }

    fn work(&mut self, amount: usize) -> Result<(), ParseError<Infallible>> {
        self.budget.spend(self.host, Resource::ParseWork, amount)?;
        Ok(())
    }
}

/// Check module export names and import attributes. Binding validity and
/// resolution of local export names are checked by the scope and context passes.
pub fn check<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    nodes: &mut [Node],
) -> Result<(), ParseError<Infallible>>
where
    H: Cancellation,
{
    if nodes.last().ok_or(Error::InvalidState)?.kind != Kind::Module {
        return Ok(());
    }
    budget.spend(
        host,
        Resource::ParseWork,
        nodes.len().checked_mul(2).ok_or(Error::Overflow)?,
    )?;
    for node in &mut *nodes {
        node.scratch = None;
    }
    let result = Names {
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

fn attribute_scope(node: Node) -> Option<Id> {
    if node.kind == Kind::ImportAttribute {
        node.parent
    } else {
        None
    }
}

fn syntax_error<E>(token: Span) -> ParseError<E> {
    match usize::try_from(token.start) {
        Ok(index) => ParseError::Syntax(index),
        Err(_) => Error::Overflow.into(),
    }
}

fn async_function(reader: &mut Reader<'_, '_>) -> Result<bool, Error> {
    let next = reader.lookahead()?;
    Ok(next.raw == "function" && !next.newline)
}

fn module_name<'s>(reader: &mut Reader<'s, '_>) -> Result<Token<'s>, Error> {
    let name = reader.bump()?;
    if name.legacy || !matches!(name.kind, TokenKind::Identifier | TokenKind::String) {
        return Err(Error::Syntax(name.start));
    }
    Ok(name)
}

fn binding(reader: &mut Reader<'_, '_>, token: Token<'_>) -> Result<(), Error> {
    if token.kind != TokenKind::Identifier {
        return Err(Error::Syntax(token.start));
    }
    reader.leaf(Kind::BindingIdentifier, token)?;
    Ok(())
}

fn string(reader: &mut Reader<'_, '_>) -> Result<(), Error> {
    let token = reader.bump()?;
    if token.kind != TokenKind::String || token.legacy {
        return Err(Error::Syntax(token.start));
    }
    reader.leaf(Kind::String, token)?;
    Ok(())
}
