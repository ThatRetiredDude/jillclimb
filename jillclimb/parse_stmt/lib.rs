//! Statement grammar. Each step emits at most one node on the parser's explicit stack.
#![no_std]
#![forbid(unsafe_code)]

use lexer::Kind as TokenKind;
use parse_core::{Action, Error, Mark, Reader, Rule};
use syntax::{Kind, Span};

const EXPRESSION: Rule = Rule::Expression {
    min: 0,
    allow_in: true,
};

#[derive(Clone, Copy, Debug)]
pub struct State {
    mark: Mark,
    phase: Phase,
}

impl State {
    pub fn new(rule: Rule) -> Self {
        Self {
            mark: Mark::default(),
            phase: Phase::Start(rule),
        }
    }

    pub fn step(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        match self.phase {
            Phase::Start(rule) => {
                self.mark = reader.mark()?;
                if rule == Rule::Program {
                    let kind = if reader.context.module {
                        Kind::Module
                    } else {
                        Kind::Script
                    };
                    self.phase = Phase::List(kind);
                    Ok(Action::Next)
                } else if matches!(rule, Rule::Block | Rule::Body) {
                    self.block(reader)
                } else if matches!(rule, Rule::Item | Rule::Statement) {
                    self.item(reader)
                } else {
                    Err(Error::InvalidState)
                }
            }
            Phase::List(kind) => {
                if kind == Kind::Block {
                    if reader.eat("}")? {
                        return self.finish(reader, kind);
                    }
                } else if reader.peek()?.kind == TokenKind::Eof {
                    reader.bump()?;
                    return self.finish(reader, kind);
                }
                Ok(Action::Call(Rule::Item))
            }
            Phase::Semicolon(kind) => {
                reader.semicolon()?;
                self.finish(reader, kind)
            }
        }
    }

    fn block(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        reader.expect("{")?;
        self.phase = Phase::List(Kind::Block);
        Ok(Action::Next)
    }

    fn item(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        let token = reader.peek()?;
        match token.raw {
            "" | "}" => Err(Error::Syntax(token.start)),
            "{" => self.block(reader),
            ";" => {
                reader.bump()?;
                self.finish(reader, Kind::Empty)
            }
            // TODO(anp) Dispatch declarations and control statements as grammar rules land.
            _ => {
                self.phase = Phase::Semicolon(Kind::ExpressionStatement);
                Ok(Action::Call(EXPRESSION))
            }
        }
    }

    fn finish(&self, reader: &mut Reader<'_, '_>, kind: Kind) -> Result<Action, Error> {
        reader.emit(kind, self.mark, Span::default())?;
        Ok(Action::Done)
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Start(Rule),
    List(Kind),
    Semicolon(Kind),
}
