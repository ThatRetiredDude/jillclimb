//! Class definitions, including static blocks, fields, and private methods.

#![no_std]
#![forbid(unsafe_code)]

use jillclimb_parse_core::{Action, Context, Error, Form, FunctionKind, Mark, Reader, Rule, span};
use jillclimb_parse_name::{Method, method_prefix, starts_name, static_name};
use jillclimb_syntax::{Id, Kind, Span};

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
                reader.context.strict = true;
                if reader.eat("@")? {
                    return Ok(self.decorator(form));
                }
                self.bind(reader, form)
            }
            Phase::Decorator(form) => {
                let id = reader.last()?;
                let expression = reader.node(id)?;
                if expression.kind == Kind::Group {
                    return self.end_decorator(reader, form);
                }
                let head = if expression.kind == Kind::Call {
                    expression.first_child.ok_or(Error::InvalidState)?
                } else {
                    id
                };
                self.check_reference(reader, form, head)
            }
            Phase::Reference(form, id) => self.check_reference(reader, form, id),
            Phase::Bind(form) => self.bind(reader, form),
            Phase::Export(default) => {
                let (kind, token) = if let Some(token) = default {
                    (Kind::ExportDefault, token)
                } else {
                    (Kind::ExportDeclaration, Span::default())
                };
                reader.emit(kind, self.start, token)?;
                Ok(Action::Done)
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
            Phase::Key(element, prefix) => self.after_key(reader, element, prefix),
            Phase::Finish(element, kind) => {
                if matches!(kind, Kind::Field | Kind::AutoAccessor) {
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

    const fn decorator(&mut self, form: Form) -> Action {
        self.phase = Phase::Decorator(form);
        Action::Call(Rule::Expression {
            min: 16,
            allow_in: true,
        })
    }

    /// Without outer parentheses the grammar permits only an identifier,
    /// dot properties and one final arguments list. Inspect one member per
    /// metered step, reusing the ordinary parser for calls and parentheses.
    fn check_reference(
        &mut self,
        reader: &mut Reader<'_, '_>,
        form: Form,
        id: Id,
    ) -> Result<Action, Error> {
        let node = reader.node(id)?;
        if node.kind == Kind::Identifier {
            return self.end_decorator(reader, form);
        }
        if node.kind != Kind::Member || reader.text(node.token)? != "." {
            let at = usize::try_from(node.span.start).map_err(|_| Error::Overflow)?;
            return Err(Error::Syntax(at));
        }
        let base = node.first_child.ok_or(Error::InvalidState)?;
        if base >= id {
            return Err(Error::InvalidState);
        }
        self.phase = Phase::Reference(form, base);
        Ok(Action::Next)
    }

    fn end_decorator(&mut self, reader: &mut Reader<'_, '_>, form: Form) -> Result<Action, Error> {
        if reader.eat("@")? {
            return Ok(self.decorator(form));
        }
        reader.emit(Kind::Decorators, self.start, Span::default())?;
        self.phase = Phase::Bind(form);
        Ok(Action::Next)
    }

    fn bind(&mut self, reader: &mut Reader<'_, '_>, form: Form) -> Result<Action, Error> {
        if form == Form::ModuleClass && reader.eat("export")? {
            let default = if reader.peek()?.raw == "default" {
                Some(span(reader.bump()?)?)
            } else {
                None
            };
            // Decorators can appear on either side of export, never both.
            // Keep this prefix outside the constructor's source text.
            let keyword = reader.peek()?;
            if keyword.raw != "class" {
                return Err(Error::Syntax(keyword.start));
            }
            self.phase = Phase::Export(default);
            let inner = if default.is_some() {
                Form::Default
            } else {
                Form::Declaration
            };
            return Ok(Action::Call(Rule::Class(inner)));
        }
        reader.expect("class")?;
        if form == Form::Expression {
            self.kind = Kind::ClassExpression;
        }
        let name = reader.peek()?;
        if name.kind == jillclimb_lexer::Kind::Identifier && name.raw != "extends" {
            reader.bump()?;
            reader.leaf(Kind::BindingIdentifier, name)?;
        } else if matches!(form, Form::Declaration | Form::ModuleClass) {
            return Err(Error::Syntax(name.start));
        }
        self.phase = Phase::Tail;
        Ok(Action::Next)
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
        if reader.peek()?.raw == "@" {
            // TODO(anp) Add element decorators with separate field, method
            // and accessor initializer timing.
            return Err(Error::Unsupported);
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
        let prefix = if reader.peek()?.raw == "accessor" {
            let next = reader.lookahead()?;
            if !next.newline && starts_name(next) {
                reader.bump()?;
                Prefix::AutoAccessor
            } else {
                Prefix::Method(Method::Ordinary)
            }
        } else {
            Prefix::Method(method_prefix(reader)?)
        };
        self.phase = Phase::Key(element, prefix);
        if reader.peek()?.kind == jillclimb_lexer::Kind::PrivateIdentifier {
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
        prefix: Prefix,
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
            let Prefix::Method(method) = prefix else {
                return Err(Error::Syntax(at));
            };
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
        if constructor {
            return Err(Error::Syntax(at));
        }
        let kind = match prefix {
            Prefix::AutoAccessor => Kind::AutoAccessor,
            Prefix::Method(Method::Ordinary) => Kind::Field,
            Prefix::Method(_) => return Err(Error::Syntax(at)),
        };
        self.phase = Phase::Finish(element, kind);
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
    Decorator(Form),
    Reference(Form, Id),
    Bind(Form),
    Export(Option<Span>),
    Tail,
    Heritage(Mark),
    Element,
    Key(Element, Prefix),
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

#[derive(Clone, Copy, Debug)]
enum Prefix {
    Method(Method),
    AutoAccessor,
}
