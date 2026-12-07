//! ECMAScript expressions on the explicit grammar stack.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb_lexer::{Goal, Kind as TokenKind};
use jillclimb_parse_core::{
    Action, Context, Error, Form, FunctionKind, Mark, Reader, Rule, reserved, span,
};
use jillclimb_syntax::{Kind, Span};

const ASSIGNMENT: u8 = 1;
const CONDITIONAL: u8 = 2;
const RELATIONAL: u8 = 9;
const SHIFT: u8 = 10;
const UNARY: u8 = 14;
const UPDATE: u8 = 15;
const MEMBER: u8 = 17;

#[derive(Clone, Copy, Debug)]
pub struct State {
    min: u8,
    allow_in: bool,
    start: Mark,
    phase: Phase,
}

impl State {
    pub fn new(rule: Rule) -> Self {
        let (min, allow_in, phase) = if let Rule::Expression { min, allow_in } = rule {
            (min, allow_in, Phase::Start)
        } else {
            (0, false, Phase::Invalid)
        };
        Self {
            min,
            allow_in,
            start: Mark::default(),
            phase,
        }
    }

    pub fn step(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        match self.phase {
            Phase::Start => self.start(reader),
            Phase::Member => self.member(reader),
            Phase::Update => self.update(reader),
            Phase::Tail => self.tail(reader),
            Phase::Finish(kind, operator) => {
                if kind == Kind::Binary {
                    check_logical(reader, reader.text(operator)?)?;
                }
                reader.emit(kind, self.start, operator)?;
                self.phase = if matches!(
                    kind,
                    Kind::Binary | Kind::Unary | Kind::PrefixUpdate | Kind::Await
                ) {
                    Phase::Tail
                } else {
                    Phase::Comma
                };
                Ok(Action::Next)
            }
            Phase::Alternate(operator) => {
                reader.expect(":")?;
                self.phase = Phase::Finish(Kind::Conditional, operator);
                Ok(self.call(ASSIGNMENT))
            }
            Phase::Comma => self.comma(reader),
            Phase::Sequence => {
                if reader.eat(",")? {
                    return Ok(self.call(ASSIGNMENT));
                }
                reader.emit(Kind::Sequence, self.start, Span::default())?;
                Ok(Action::Done)
            }
            Phase::AsyncHead => {
                if reader.peek()?.raw == "(" {
                    return self.open(reader, Head::Async);
                }
                self.phase = Phase::Parameter(reader.mark()?, Head::Async);
                let parameter = reader.bump()?;
                if reserved(parameter.raw) {
                    return Err(Error::Syntax(parameter.start));
                }
                reader.leaf(Kind::Identifier, parameter)?;
                Ok(Action::Next)
            }
            Phase::Parameter(mark, head) => {
                reader.emit(Kind::Parameters, mark, Span::default())?;
                self.arrow(reader, head)
            }
            Phase::Spread(list, mark) => {
                reader.emit(Kind::Spread, mark, Span::default())?;
                self.phase = Phase::List(list);
                Ok(Action::Next)
            }
            Phase::List(mut list) => {
                if reader.eat(",")? {
                    if reader.peek()?.raw == ")" {
                        return self.close(reader, list, End::Trailing);
                    }
                    list.multiple = true;
                    return self.item(reader, list);
                }
                self.close(reader, list, End::Plain)
            }
            Phase::Group => self.group(reader),
            Phase::Invalid => Err(Error::InvalidState),
        }
    }

    fn start(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        self.start = reader.mark()?;
        let token = reader.peek()?;
        self.phase = Phase::Member;
        let kind = match token.raw {
            "+" | "-" | "~" | "!" | "void" | "typeof" | "delete" => {
                return self.prefix(reader, Kind::Unary, UNARY);
            }
            "++" | "--" => return self.prefix(reader, Kind::PrefixUpdate, UPDATE),
            "await" if reader.context.allows_await() => {
                return self.prefix(reader, Kind::Await, UNARY);
            }
            "yield" if reader.context.allows_yield() => return self.yield_expression(reader),
            "(" => return self.open(reader, Head::Plain),
            "[" => return Ok(Action::Call(Rule::Array)),
            "{" => return Ok(Action::Call(Rule::Object)),
            "class" | "@" => return Ok(Action::Call(Rule::Class(Form::Expression))),
            "function" => return Ok(Action::Call(Rule::Function(Form::Expression))),
            "new" | "import" | "super" => return Ok(self.member_start()),
            "/" | "/=" => {
                let regexp = reader.scan(Goal::RegExp)?;
                reader.leaf(Kind::RegExp, regexp)?;
                return Ok(Action::Next);
            }
            "true" | "false" => Kind::Boolean,
            "null" => Kind::Null,
            "this" => Kind::This,
            _ => match token.kind {
                TokenKind::Identifier => return self.identifier(reader),
                TokenKind::PrivateIdentifier => return self.private_in(reader),
                TokenKind::Number => Kind::Number,
                TokenKind::BigInt => Kind::BigInt,
                TokenKind::String => Kind::String,
                TokenKind::Template | TokenKind::TemplateHead => return Ok(self.member_start()),
                TokenKind::Eof
                | TokenKind::Punctuator
                | TokenKind::RegExp
                | TokenKind::TemplateMiddle
                | TokenKind::TemplateTail => {
                    return Err(Error::Syntax(token.start));
                }
            },
        };
        reader.bump()?;
        reader.leaf(kind, token)?;
        Ok(Action::Next)
    }

    fn identifier(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        let token = reader.peek()?;
        if reserved(token.raw) {
            return Err(Error::Syntax(token.start));
        }
        let next = reader.lookahead()?;
        if !next.newline {
            if token.raw == "async" && next.raw == "function" {
                return Ok(Action::Call(Rule::Function(Form::Expression)));
            }
            if self.min <= ASSIGNMENT {
                if next.raw == "=>" {
                    self.phase = Phase::Parameter(self.start, Head::Plain);
                } else if token.raw == "async"
                    && (next.raw == "("
                        || (next.kind == TokenKind::Identifier && reader.lookahead2()?.raw == "=>"))
                {
                    self.phase = Phase::AsyncHead;
                }
            }
        }
        reader.bump()?;
        reader.leaf(Kind::Identifier, token)?;
        Ok(Action::Next)
    }

    fn prefix(
        &mut self,
        reader: &mut Reader<'_, '_>,
        kind: Kind,
        power: u8,
    ) -> Result<Action, Error> {
        let operator = reader.bump()?;
        if self.min > power {
            return Err(Error::Syntax(operator.start));
        }
        self.phase = Phase::Finish(kind, span(operator)?);
        Ok(self.call(UNARY))
    }

    fn yield_expression(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        let operator = reader.bump()?;
        if self.min > ASSIGNMENT {
            return Err(Error::Syntax(operator.start));
        }
        let next = reader.peek()?;
        // Annex B.3.5 allows a sloppy for-in initializer to end in a bare yield.
        if next.newline
            || (!self.allow_in && next.raw == "in")
            || matches!(next.raw, "" | "," | ";" | ")" | "]" | "}" | ":")
        {
            reader.leaf(Kind::Yield, operator)?;
            self.phase = Phase::Comma;
            return Ok(Action::Next);
        }
        let kind = if reader.eat("*")? {
            Kind::YieldStar
        } else {
            Kind::Yield
        };
        self.phase = Phase::Finish(kind, span(operator)?);
        Ok(self.call(ASSIGNMENT))
    }

    fn private_in(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        let token = reader.bump()?;
        if !self.allow_in || self.min > RELATIONAL {
            return Err(Error::Syntax(token.start));
        }
        reader.leaf(Kind::PrivateIdentifier, token)?;
        self.phase = Phase::Finish(Kind::Binary, span(reader.expect("in")?)?);
        Ok(self.call(SHIFT))
    }

    const fn member_start(&self) -> Action {
        Action::Call(Rule::MemberStart {
            allow_call: self.min < MEMBER,
        })
    }

    fn member(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        let token = reader.peek()?;
        let allow_call = self.min < MEMBER;
        if matches!(token.raw, "." | "?." | "[")
            || (allow_call && token.raw == "(")
            || matches!(token.kind, TokenKind::Template | TokenKind::TemplateHead)
        {
            self.phase = Phase::Update;
            return Ok(Action::Call(Rule::MemberTail {
                start: self.start,
                allow_call,
            }));
        }
        self.update(reader)
    }

    fn update(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        let token = reader.peek()?;
        if self.min <= UPDATE && !token.newline && matches!(token.raw, "++" | "--") {
            reader.bump()?;
            reader.emit(Kind::PostfixUpdate, self.start, span(token)?)?;
            self.phase = Phase::Tail;
            return Ok(Action::Next);
        }
        self.tail(reader)
    }

    fn tail(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        let token = reader.peek()?;
        if token.raw == "?" && self.min <= CONDITIONAL {
            self.phase = Phase::Alternate(span(reader.bump()?)?);
            // Only the middle operand resets the grammar's In parameter.
            return Ok(Action::Call(Rule::Expression {
                min: ASSIGNMENT,
                allow_in: true,
            }));
        }
        let Some((left, right)) = binding_power(token.raw) else {
            return self.comma(reader);
        };
        if left < self.min || (token.raw == "in" && !self.allow_in) {
            return Ok(Action::Done);
        }
        if token.raw == "**"
            && matches!(reader.node(reader.last()?)?.kind, Kind::Unary | Kind::Await)
        {
            return Err(Error::Syntax(token.start));
        }
        check_logical(reader, token.raw)?;
        let kind = if left == ASSIGNMENT {
            Kind::Assignment
        } else {
            Kind::Binary
        };
        self.phase = Phase::Finish(kind, span(reader.bump()?)?);
        Ok(self.call(right))
    }

    fn comma(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        if self.min == 0 && reader.eat(",")? {
            self.phase = Phase::Sequence;
            return Ok(self.call(ASSIGNMENT));
        }
        Ok(Action::Done)
    }

    const fn call(&self, min: u8) -> Action {
        Action::Call(Rule::Expression {
            min,
            allow_in: self.allow_in,
        })
    }

    // Parse the cover grammar once. The token after ')' determines whether
    // its children belong to a group, a call to async, or formal parameters.
    fn open(&mut self, reader: &mut Reader<'_, '_>, head: Head) -> Result<Action, Error> {
        let list = List {
            head,
            start: reader.mark()?,
            opening: span(reader.expect("(")?)?,
            contents: reader.mark()?,
            multiple: false,
            spread: false,
        };
        if reader.peek()?.raw == ")" {
            return self.close(reader, list, End::Empty);
        }
        self.item(reader, list)
    }

    fn item(&mut self, reader: &mut Reader<'_, '_>, mut list: List) -> Result<Action, Error> {
        if reader.peek()?.raw == "..." {
            let mark = reader.mark()?;
            reader.bump()?;
            list.spread = true;
            self.phase = Phase::Spread(list, mark);
        } else {
            self.phase = Phase::List(list);
        }
        Ok(Action::Call(Rule::Expression {
            min: ASSIGNMENT,
            allow_in: true,
        }))
    }

    fn close(
        &mut self,
        reader: &mut Reader<'_, '_>,
        list: List,
        end: End,
    ) -> Result<Action, Error> {
        let close = reader.peek()?;
        if close.raw != ")" {
            return Err(Error::Syntax(close.start));
        }
        let params = self.min <= ASSIGNMENT && reader.lookahead()?.raw == "=>";
        if params || list.head == Head::Async {
            reader.bump()?;
            let id = if params {
                reader.emit(Kind::Parameters, list.start, Span::default())?
            } else {
                reader.emit(Kind::Call, self.start, list.opening)?
            };
            if end == End::Trailing {
                reader.trailing_comma(id)?;
            }
            if params {
                return self.arrow(reader, list.head);
            }
            self.phase = Phase::Member;
            return Ok(Action::Next);
        }
        if list.spread || end != End::Plain {
            return Err(Error::Syntax(close.start));
        }
        if list.multiple {
            reader.emit(Kind::Sequence, list.contents, Span::default())?;
            self.phase = Phase::Group;
            return Ok(Action::Next);
        }
        self.group(reader)
    }

    fn group(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        reader.expect(")")?;
        reader.emit(Kind::Group, self.start, Span::default())?;
        self.phase = Phase::Member;
        Ok(Action::Next)
    }

    fn arrow(&mut self, reader: &mut Reader<'_, '_>, head: Head) -> Result<Action, Error> {
        let operator = reader.expect("=>")?;
        if operator.newline {
            return Err(Error::Syntax(operator.start));
        }
        let (kind, function) = match head {
            Head::Async => (Kind::AsyncArrow, FunctionKind::AsyncArrow),
            Head::Plain => (Kind::Arrow, FunctionKind::Arrow),
        };
        self.phase = Phase::Finish(kind, span(operator)?);
        let body = if reader.peek()?.raw == "{" {
            Rule::Body
        } else {
            Rule::Expression {
                min: ASSIGNMENT,
                allow_in: self.allow_in,
            }
        };
        Ok(Action::CallIn(
            body,
            Context {
                function,
                ..reader.context
            },
        ))
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Start,
    Member,
    Update,
    Tail,
    Finish(Kind, Span),
    Alternate(Span),
    Comma,
    Sequence,
    AsyncHead,
    Parameter(Mark, Head),
    Spread(List, Mark),
    List(List),
    Group,
    Invalid,
}

#[derive(Clone, Copy, Debug)]
struct List {
    head: Head,
    start: Mark,
    opening: Span,
    contents: Mark,
    multiple: bool,
    spread: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Head {
    Plain,
    Async,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum End {
    Empty,
    Plain,
    Trailing,
}

// Direct operands of ?? cannot be && or || expressions. Group nodes
// delimit independent ShortCircuitExpressions even on the right of ??.
fn check_logical(reader: &Reader<'_, '_>, raw: &str) -> Result<(), Error> {
    if matches!(raw, "??" | "||" | "&&") {
        let operand = reader.node(reader.last()?)?;
        if operand.kind == Kind::Binary {
            let nested = reader.text(operand.token)?;
            if matches!((raw, nested), ("??", "&&" | "||") | ("&&" | "||", "??")) {
                return Err(Error::Syntax(reader.position()));
            }
        }
    }
    Ok(())
}

// Equal left and right powers give assignment and exponentiation their
// right associativity. Every other binary operator groups to the left.
fn binding_power(raw: &str) -> Option<(u8, u8)> {
    Some(match raw {
        "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "**=" | "&=" | "|=" | "^=" | "<<=" | ">>="
        | ">>>=" | "&&=" | "||=" | "??=" => (ASSIGNMENT, ASSIGNMENT),
        "||" | "??" => (3, 4),
        "&&" => (4, 5),
        "|" => (5, 6),
        "^" => (6, 7),
        "&" => (7, 8),
        "==" | "!=" | "===" | "!==" => (8, RELATIONAL),
        "<" | "<=" | ">" | ">=" | "in" | "instanceof" => (RELATIONAL, SHIFT),
        "<<" | ">>" | ">>>" => (SHIFT, 11),
        "+" | "-" => (11, 12),
        "*" | "/" | "%" => (12, 13),
        "**" => (13, 13),
        _ => return None,
    })
}
