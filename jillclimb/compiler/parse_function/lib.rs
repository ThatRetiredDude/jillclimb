//! Function headers and formal parameters on the explicit grammar stack.

#![no_std]

use core::convert::Infallible;

use jillclimb_parse_core::{
    Action, Context, Error, Form, FunctionKind, Mark, ParseError, Reader, Rule, span,
};
use jillclimb_policy::{Budget, Cancellation, Resource};
use jillclimb_syntax::{Id, Kind, Node, Span};

#[derive(Clone, Copy, Debug)]
pub struct State(Step);

impl State {
    pub const fn new(rule: Rule) -> Self {
        Self(Step::Start(rule))
    }

    pub fn step(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        match self.0 {
            Step::Start(Rule::Function(form)) => self.function(reader, form),
            Step::Start(Rule::Method(function)) => {
                let mark = reader.mark()?;
                let token = span(reader.peek()?)?;
                self.start(reader.context, mark, token, function, Form::Expression)
            }
            Step::Start(Rule::Parameters) => {
                let mark = reader.mark()?;
                let token = span(reader.expect("(")?)?;
                let list = List { mark, token };
                if reader.context.function == FunctionKind::Getter
                    || (reader.peek()?.raw == ")"
                        && reader.context.function != FunctionKind::Setter)
                {
                    return list.finish(reader, false);
                }
                self.parameter(reader, list)
            }
            Step::Start(_) => Err(Error::InvalidState),
            Step::Body(header, context) => {
                self.0 = Step::Finish(header);
                Ok(Action::CallIn(Rule::Body, context))
            }
            Step::Finish(header) => {
                reader.emit(header.kind, header.mark, header.token)?;
                Ok(Action::Done)
            }
            Step::Bound(list, mark) => {
                if reader.peek()?.raw == "=" {
                    let token = span(reader.bump()?)?;
                    self.0 = Step::Default(list, mark, token);
                    Ok(Action::Call(Rule::Expression {
                        min: 1,
                        allow_in: true,
                    }))
                } else {
                    self.next_parameter(reader, list)
                }
            }
            Step::Default(list, mark, token) => {
                reader.emit(Kind::DefaultValue, mark, token)?;
                self.0 = Step::NextParameter(list);
                Ok(Action::Next)
            }
            Step::NextParameter(list) => self.next_parameter(reader, list),
            Step::Rest(list, mark, token) => {
                reader.emit(Kind::Rest, mark, token)?;
                self.0 = Step::End(list);
                Ok(Action::Next)
            }
            Step::End(list) => list.finish(reader, false),
        }
    }

    fn function(&mut self, reader: &mut Reader<'_, '_>, form: Form) -> Result<Action, Error> {
        let mark = reader.mark()?;
        let token = span(reader.peek()?)?;
        let asynchronous = reader.eat("async")?;
        let keyword = reader.expect("function")?;
        if asynchronous && keyword.newline {
            return Err(Error::Syntax(keyword.start));
        }
        let function = match (asynchronous, reader.eat("*")?) {
            (false, false) => FunctionKind::Normal,
            (false, true) => FunctionKind::Generator,
            (true, false) => FunctionKind::Async,
            (true, true) => FunctionKind::AsyncGenerator,
        };
        let name = reader.peek()?;
        if name.kind == jillclimb_lexer::Kind::Identifier {
            reader.bump()?;
            reader.leaf(Kind::BindingIdentifier, name)?;
        } else if form == Form::Declaration {
            return Err(Error::Syntax(name.start));
        }
        self.start(reader.context, mark, token, function, form)
    }

    fn start(
        &mut self,
        context: Context,
        mark: Mark,
        token: Span,
        function: FunctionKind,
        form: Form,
    ) -> Result<Action, Error> {
        let (declaration, expression) = match function {
            FunctionKind::Normal | FunctionKind::Getter | FunctionKind::Setter => {
                (Kind::FunctionDeclaration, Kind::FunctionExpression)
            }
            FunctionKind::Generator => (Kind::GeneratorDeclaration, Kind::GeneratorExpression),
            FunctionKind::Async => (
                Kind::AsyncFunctionDeclaration,
                Kind::AsyncFunctionExpression,
            ),
            FunctionKind::AsyncGenerator => (
                Kind::AsyncGeneratorDeclaration,
                Kind::AsyncGeneratorExpression,
            ),
            FunctionKind::None
            | FunctionKind::Arrow
            | FunctionKind::AsyncArrow
            | FunctionKind::StaticBlock
            | FunctionKind::Field => return Err(Error::InvalidState),
        };
        let kind = if form == Form::Expression {
            expression
        } else {
            declaration
        };
        let context = Context {
            function,
            ..context
        };
        self.0 = Step::Body(Header { mark, token, kind }, context);
        Ok(Action::CallIn(Rule::Parameters, context))
    }

    fn parameter(&mut self, reader: &mut Reader<'_, '_>, list: List) -> Result<Action, Error> {
        let mark = reader.mark()?;
        let token = reader.peek()?;
        if token.raw == "..." {
            if reader.context.function == FunctionKind::Setter {
                return Err(Error::Syntax(token.start));
            }
            reader.bump()?;
            self.0 = Step::Rest(list, mark, span(token)?);
        } else {
            self.0 = Step::Bound(list, mark);
        }
        Ok(Action::Call(Rule::BindingPattern))
    }

    fn next_parameter(&mut self, reader: &mut Reader<'_, '_>, list: List) -> Result<Action, Error> {
        // PropertySetParameterList is a single FormalParameter. It cannot
        // contain a trailing comma, even though FormalParameters can.
        if reader.context.function == FunctionKind::Setter || !reader.eat(",")? {
            return list.finish(reader, false);
        }
        if reader.peek()?.raw == ")" {
            return list.finish(reader, true);
        }
        self.parameter(reader, list)
    }
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Start(Rule),
    Body(Header, Context),
    Finish(Header),
    Bound(List, Mark),
    Default(List, Mark, Span),
    NextParameter(List),
    Rest(List, Mark, Span),
    End(List),
}

#[derive(Clone, Copy, Debug)]
struct Header {
    mark: Mark,
    token: Span,
    kind: Kind,
}

#[derive(Clone, Copy, Debug)]
struct List {
    mark: Mark,
    token: Span,
}

impl List {
    fn finish(self, reader: &mut Reader<'_, '_>, trailing: bool) -> Result<Action, Error> {
        reader.expect(")")?;
        let id = reader.emit(Kind::Parameters, self.mark, self.token)?;
        if trailing {
            reader.trailing_comma(id)?;
        }
        Ok(Action::Done)
    }
}

/// Check function and arrow bodies after strictness propagation and resolution
/// of binding patterns. Inherited strictness alone does not prohibit defaults,
/// destructuring or rest parameters.
pub fn check<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    nodes: &[Node],
) -> Result<(), ParseError<Infallible>>
where
    H: Cancellation,
{
    for parameters in nodes {
        budget.spend(host, Resource::ParseWork, 1)?;
        if parameters.kind != Kind::Parameters || parameters.first_child.is_none() {
            continue;
        }
        let body = node(nodes, parameters.next.ok_or(Error::InvalidState)?)?;
        if body.kind != Kind::Block || !body.strict {
            continue;
        }
        // The Directive Prologue ends at the first statement other than
        // a bare string literal. Its exact source spelling matters.
        let mut next = body.first_child;
        while let Some(id) = next {
            budget.spend(host, Resource::ParseWork, 1)?;
            let statement = node(nodes, id)?;
            if statement.kind != Kind::ExpressionStatement {
                break;
            }
            let literal = node(nodes, statement.first_child.ok_or(Error::InvalidState)?)?;
            if literal.kind != Kind::String {
                break;
            }
            if matches!(
                literal.token.text(source).ok_or(Error::InvalidState)?,
                "'use strict'" | "\"use strict\""
            ) {
                let mut parameter = parameters.first_child;
                while let Some(id) = parameter {
                    budget.spend(host, Resource::ParseWork, 1)?;
                    let binding = node(nodes, id)?;
                    if binding.kind != Kind::BindingIdentifier {
                        let offset =
                            usize::try_from(literal.token.start).map_err(|_| Error::Overflow)?;
                        return Err(ParseError::Syntax(offset));
                    }
                    parameter = binding.next;
                }
                break;
            }
            next = statement.next;
        }
    }
    Ok(())
}

fn node(nodes: &[Node], id: Id) -> Result<&Node, Error> {
    let node = nodes.get(id.index()).ok_or(Error::InvalidState)?;
    if node.next.is_some_and(|next| next <= id) {
        return Err(Error::InvalidState);
    }
    Ok(node)
}
