//! Class definitions, including static blocks, fields, and private methods.

#![no_std]
#![forbid(unsafe_code)]

use parse_core::{Action, Context, Error, Form, FunctionKind, Mark, ParseError, Reader, Rule};
use parse_name::{Method, method_prefix, starts_name, static_name};
use policy::{Budget, Host, Resource};
use syntax::{Id, Kind, Node, Span};

/// A frame for one class. Heritage, names, initializers and method bodies
/// all run on the parser's explicit work stack.
#[derive(Clone, Copy, Debug)]
pub struct State {
    phase: Phase,
    kind: Kind,
    start: Mark,
    body: Mark,
    constructor: bool,
}

impl State {
    pub fn new(rule: Rule) -> Self {
        let phase = if let Rule::Class(form) = rule {
            Phase::Start(form)
        } else {
            Phase::Invalid
        };
        Self {
            phase,
            kind: Kind::ClassDeclaration,
            start: Mark::default(),
            body: Mark::default(),
            constructor: false,
        }
    }

    pub fn step(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        match self.phase {
            Phase::Invalid => Err(Error::InvalidState),
            Phase::Start(form) => {
                self.start = reader.mark()?;
                reader.expect("class")?;
                reader.context.strict = true;
                if form == Form::Expression {
                    self.kind = Kind::ClassExpression;
                }
                let name = reader.peek()?;
                if name.kind == lexer::Kind::Identifier && name.raw != "extends" {
                    reader.bump()?;
                    reader.leaf(Kind::BindingIdentifier, name)?;
                } else if form == Form::Declaration {
                    return Err(Error::Syntax(name.start));
                }
                self.phase = Phase::Tail;
                Ok(Action::Next)
            }
            Phase::Tail => {
                let mark = reader.mark()?;
                if reader.eat("extends")? {
                    self.phase = Phase::Heritage(mark);
                    return Ok(Action::Call(Rule::Expression {
                        min: 16,
                        allow_in: true,
                    }));
                }
                self.open_body(reader)
            }
            Phase::Heritage(mark) => {
                reader.emit(Kind::Extends, mark, Span::default())?;
                self.open_body(reader)
            }
            Phase::Element => self.element(reader),
            Phase::Key(element, method) => self.after_key(reader, element, method),
            Phase::Finish(element, kind) => {
                if kind == Kind::Field {
                    reader.semicolon()?;
                }
                reader.emit(kind, element.start, Span::default())?;
                self.phase = if let Some(mark) = element.static_prefix {
                    Phase::Static(mark)
                } else {
                    Phase::Element
                };
                Ok(Action::Next)
            }
            Phase::Static(mark) => {
                reader.emit(Kind::Static, mark, Span::default())?;
                self.phase = Phase::Element;
                Ok(Action::Next)
            }
            Phase::End => {
                reader.emit(self.kind, self.start, Span::default())?;
                self.phase = Phase::Invalid;
                Ok(Action::Done)
            }
        }
    }

    fn open_body(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        self.body = reader.mark()?;
        reader.expect("{")?;
        self.phase = Phase::Element;
        Ok(Action::Next)
    }

    fn element(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        if reader.eat("}")? {
            reader.emit(Kind::ClassBody, self.body, Span::default())?;
            self.phase = Phase::End;
            return Ok(Action::Next);
        }
        if reader.eat(";")? {
            return Ok(Action::Next);
        }
        let mut element = Element {
            start: reader.mark()?,
            static_prefix: None,
        };
        if reader.peek()?.raw == "static" {
            let next = reader.lookahead()?;
            if next.raw == "{" {
                reader.bump()?;
                self.phase = Phase::Finish(element, Kind::StaticBlock);
                let context = Context {
                    function: FunctionKind::StaticBlock,
                    ..reader.context
                };
                return Ok(Action::CallIn(Rule::Block, context));
            }
            if starts_name(next) || next.raw == "*" {
                reader.bump()?;
                element.static_prefix = Some(element.start);
                element.start = reader.mark()?;
            }
        }
        let method = method_prefix(reader)?;
        self.phase = Phase::Key(element, method);
        if reader.peek()?.kind == lexer::Kind::PrivateIdentifier {
            let token = reader.bump()?;
            reader.leaf(Kind::PrivateIdentifier, token)?;
            Ok(Action::Next)
        } else {
            Ok(Action::Call(Rule::PropertyName))
        }
    }

    fn after_key(
        &mut self,
        reader: &mut Reader<'_, '_>,
        element: Element,
        method: Method,
    ) -> Result<Action, Error> {
        let key = reader.node(reader.last()?)?;
        let at = usize::try_from(key.span.start).map_err(|_| Error::Overflow)?;
        let is_static = element.static_prefix.is_some();
        if key.kind == Kind::PrivateIdentifier && static_name(reader.source(), key, "#constructor")?
            || is_static && static_name(reader.source(), key, "prototype")?
        {
            return Err(Error::Syntax(at));
        }
        let constructor = static_name(reader.source(), key, "constructor")?;
        if reader.peek()?.raw == "(" {
            let kind = if constructor && !is_static {
                if self.constructor || method != Method::Ordinary {
                    return Err(Error::Syntax(at));
                }
                self.constructor = true;
                Kind::Constructor
            } else {
                method.kind()
            };
            self.phase = Phase::Finish(element, kind);
            return Ok(Action::Call(Rule::Method(method.function())));
        }
        if constructor || method != Method::Ordinary {
            return Err(Error::Syntax(at));
        }
        self.phase = Phase::Finish(element, Kind::Field);
        if reader.eat("=")? {
            let context = Context {
                function: FunctionKind::Field,
                ..reader.context
            };
            return Ok(Action::CallIn(
                Rule::Expression {
                    min: 1,
                    allow_in: true,
                },
                context,
            ));
        }
        Ok(Action::Next)
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Start(Form),
    Tail,
    Heritage(Mark),
    Element,
    Key(Element, Method),
    Finish(Element, Kind),
    Static(Mark),
    End,
    Invalid,
}

#[derive(Clone, Copy, Debug)]
struct Element {
    start: Mark,
    static_prefix: Option<Mark>,
}

struct PrivateNames<'a, H> {
    host: &'a H,
    budget: &'a mut Budget,
    source: &'a str,
    nodes: &'a [Node],
}

impl<H: Host> PrivateNames<'_, H> {
    fn check(&mut self, id: Id, key: Node) -> Result<(), ParseError<H::Error>> {
        let at = usize::try_from(key.span.start).map_err(|_| Error::Overflow)?;
        let parent = key.parent.ok_or(Error::InvalidState)?;
        let node = self.get(parent)?;
        let first = node.first_child == Some(id);
        let declaration = if first
            && matches!(
                node.kind,
                Kind::Method | Kind::Getter | Kind::Setter | Kind::Field
            ) {
            let owner = self.get(node.parent.ok_or(Error::InvalidState)?)?;
            Some((node.kind, owner.kind == Kind::Static))
        } else {
            let operator = node.token.text(self.source);
            let membership = node.kind == Kind::Binary && first && operator == Some("in");
            let access = matches!(node.kind, Kind::Member | Kind::OptionalMember)
                && !first
                && matches!(operator, Some("." | "?."));
            if !membership && !access {
                return Err(ParseError::Syntax(at));
            }
            None
        };

        // Only ClassBody introduces private names. In particular, a class's
        // own extends expression can see outer names but not its own.
        let mut previous = id;
        let mut ancestor = Some(parent);
        while let Some(index) = ancestor {
            if index <= previous {
                return Err(Error::InvalidState.into());
            }
            previous = index;
            let scope = self.get(index)?;
            ancestor = scope.parent;
            if scope.kind != Kind::ClassBody {
                continue;
            }
            let mut next = scope.first_child;
            while let Some(child) = next {
                let mut element = self.get(child)?;
                next = element.next;
                if next.is_some_and(|sibling| sibling <= child) {
                    return Err(Error::InvalidState.into());
                }
                let is_static = element.kind == Kind::Static;
                if is_static {
                    element = self.get(element.first_child.ok_or(Error::InvalidState)?)?;
                }
                if !matches!(
                    element.kind,
                    Kind::Method | Kind::Getter | Kind::Setter | Kind::Field
                ) {
                    continue;
                }
                let name = element.first_child.ok_or(Error::InvalidState)?;
                if name == id {
                    // Earlier declarations have all been compared with this one.
                    return Ok(());
                }
                let bound = self.get(name)?;
                if bound.kind != Kind::PrivateIdentifier || !self.same(key.token, bound.token)? {
                    continue;
                }
                let Some((kind, static_binding)) = declaration else {
                    return Ok(());
                };
                if static_binding != is_static
                    || !matches!(
                        (kind, element.kind),
                        (Kind::Getter, Kind::Setter) | (Kind::Setter, Kind::Getter)
                    )
                {
                    return Err(ParseError::Syntax(at));
                }
            }
            if declaration.is_some() {
                return Err(Error::InvalidState.into());
            }
        }
        Err(ParseError::Syntax(at))
    }

    fn get(&mut self, id: Id) -> Result<Node, ParseError<H::Error>> {
        self.budget.charge(self.host, Resource::ParseWork, 1)?;
        self.nodes
            .get(id.index())
            .copied()
            .ok_or_else(|| Error::InvalidState.into())
    }

    fn same(&mut self, a: Span, b: Span) -> Result<bool, ParseError<H::Error>> {
        let first = a.text(self.source).ok_or(Error::InvalidState)?;
        let second = b.text(self.source).ok_or(Error::InvalidState)?;
        let cost = first
            .len()
            .checked_add(second.len())
            .ok_or(Error::Overflow)?;
        self.budget.charge(self.host, Resource::ParseWork, cost)?;
        Ok(lexer::identifier_chars(first).eq(lexer::identifier_chars(second)))
    }
}

/// Check private references against complete class bodies, allowing forward
/// declarations. Use existing AST links without scratch storage. Repeated
/// searches can be quadratic, so charge every link and every compared byte.
pub fn check<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    nodes: &[Node],
) -> Result<(), ParseError<H::Error>>
where
    H: Host,
{
    let mut names = PrivateNames {
        host,
        budget,
        source,
        nodes,
    };
    for (index, key) in nodes.iter().enumerate() {
        names.budget.charge(host, Resource::ParseWork, 1)?;
        if key.kind == Kind::PrivateIdentifier {
            names.check(Id::new(index).ok_or(Error::Overflow)?, *key)?;
        }
    }
    Ok(())
}
