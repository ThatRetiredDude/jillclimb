//! Iterative ECMAScript expression parsing.
#![no_std]
#![forbid(unsafe_code)]

use lexer::Kind as TokenKind;
use parse_core::{Action, Error, Mark, Reader, Rule, span};
use syntax::{Kind, Span};

const UNARY: u8 = 14;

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
            Phase::Tail => self.tail(reader),
            Phase::Finish(kind, operator) => {
                if kind == Kind::Group {
                    reader.expect(")")?;
                }
                reader.emit(kind, self.start, operator)?;
                self.phase = Phase::Tail;
                Ok(Action::Next)
            }
            Phase::Invalid => Err(Error::InvalidState),
        }
    }

    fn start(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        self.start = reader.mark()?;
        let token = reader.bump()?;
        let kind = match token.raw {
            "+" | "-" | "~" | "!" | "void" | "typeof" if self.min <= UNARY => {
                self.phase = Phase::Finish(Kind::Unary, span(token)?);
                return Ok(self.call(UNARY));
            }
            "(" => {
                self.phase = Phase::Finish(Kind::Group, Span::default());
                return Ok(Action::Call(Rule::Expression {
                    min: 0,
                    allow_in: true,
                }));
            }
            "true" | "false" => Kind::Boolean,
            "null" => Kind::Null,
            _ if token.kind == TokenKind::Number => Kind::Number,
            _ if token.kind == TokenKind::String => Kind::String,
            // TODO(anp) add the remaining primary, update and unary expressions.
            _ => return Err(Error::Unsupported),
        };
        if token.legacy && reader.context.strict {
            return Err(Error::Syntax(token.start));
        }
        reader.leaf(kind, token)?;
        self.phase = Phase::Tail;
        Ok(Action::Next)
    }

    fn tail(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        let token = reader.peek()?;
        // These suffixes can continue an expression across a line break.
        // TODO(anp) replace this guard with member and assignment parsing.
        if matches!(token.raw, "(" | "[" | "." | "?." | "?" | "=>" | "??" | "=")
            || token.raw.starts_with('`')
        {
            return Err(Error::Unsupported);
        }
        let Some((left, right)) = binding_power(token.raw) else {
            return Ok(Action::Done);
        };
        if left < self.min || (token.raw == "in" && !self.allow_in) {
            return Ok(Action::Done);
        }
        if token.raw == "**" && reader.node(reader.last()?)?.kind == Kind::Unary {
            return Err(Error::Syntax(token.start));
        }
        self.phase = Phase::Finish(Kind::Binary, span(reader.bump()?)?);
        Ok(self.call(right))
    }

    const fn call(&self, min: u8) -> Action {
        Action::Call(Rule::Expression {
            min,
            allow_in: self.allow_in,
        })
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Start,
    Tail,
    Finish(Kind, Span),
    Invalid,
}

// Equal left and right powers make exponentiation right-associative.
fn binding_power(raw: &str) -> Option<(u8, u8)> {
    Some(match raw {
        "||" => (3, 4),
        "&&" => (4, 5),
        "|" => (5, 6),
        "^" => (6, 7),
        "&" => (7, 8),
        "==" | "!=" | "===" | "!==" => (8, 9),
        "<" | "<=" | ">" | ">=" | "in" | "instanceof" => (9, 10),
        "<<" | ">>" | ">>>" => (10, 11),
        "+" | "-" => (11, 12),
        "*" | "/" | "%" => (12, 13),
        "**" => (13, 13),
        _ => return None,
    })
}
