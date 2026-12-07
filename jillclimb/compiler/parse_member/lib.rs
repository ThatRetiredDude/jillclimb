//! Left-hand-side expressions and template components on the parser stack.

#![no_std]
#![forbid(unsafe_code)]

use jillclimb_lexer::{Goal, Kind as Lexeme, Token};
use jillclimb_parse_core::{Action, Error, Mark, Reader, Rule, span};
use jillclimb_syntax::{Kind, Span};

/// Each suffix takes the entire preceding expression as its first child.
#[derive(Clone, Copy, Debug)]
pub struct State {
    phase: Phase,
    start: Mark,
    token: Span,
    allow_call: bool,
    chain: bool,
}

impl State {
    pub fn new(rule: Rule) -> Self {
        let (phase, start, allow_call) = if let Rule::MemberStart { allow_call } = rule {
            (Phase::Start, Mark::default(), allow_call)
        } else if let Rule::MemberTail { start, allow_call } = rule {
            (Phase::Tail, start, allow_call)
        } else {
            (Phase::Invalid, Mark::default(), false)
        };
        Self {
            phase,
            start,
            token: Span::default(),
            allow_call,
            chain: false,
        }
    }

    pub fn step(&mut self, r: &mut Reader<'_, '_>) -> Result<Action, Error> {
        match self.phase {
            Phase::Start => self.start(r),
            Phase::New => {
                if r.eat("(")? {
                    return self.arguments(r, Arguments::New);
                }
                r.emit(Kind::New, self.start, self.token)?;
                Ok(Action::Done)
            }
            Phase::Tail => self.tail(r),
            Phase::Member(kind, computed) => {
                if computed {
                    r.expect("]")?;
                }
                r.emit(kind, self.start, self.token)?;
                self.phase = Phase::Tail;
                Ok(Action::Next)
            }
            Phase::Spread(args, start, token) => {
                r.emit(Kind::Spread, start, token)?;
                self.phase = Phase::Argument(args);
                Ok(Action::Next)
            }
            Phase::Argument(args) => {
                let comma = r.eat(",")?;
                // Source Phase Imports accepts exactly one expression
                // without a trailing comma. Deferred calls permit options.
                if comma && (matches!(args, Arguments::Source) || r.peek()?.raw != ")") {
                    let next = match args {
                        Arguments::Import => Arguments::ImportOptions,
                        Arguments::Deferred => Arguments::DeferredOptions,
                        Arguments::Source
                        | Arguments::ImportOptions
                        | Arguments::DeferredOptions => {
                            return Err(Error::Syntax(r.peek()?.start));
                        }
                        Arguments::New | Arguments::Optional | Arguments::Call => args,
                    };
                    self.argument(r, next)
                } else {
                    r.expect(")")?;
                    self.end_arguments(r, args, comma)
                }
            }
            Phase::Substitution(template) => {
                let part = r.scan(Goal::TemplateTail)?;
                if !matches!(part.kind, Lexeme::TemplateMiddle | Lexeme::TemplateTail) {
                    return Err(Error::Syntax(part.start));
                }
                self.part(r, part, template)
            }
            Phase::Template(template) => {
                r.emit(Kind::Template, template.start, Span::default())?;
                if template.tagged {
                    self.phase = Phase::Tagged;
                    Ok(Action::Next)
                } else {
                    Ok(Action::Done)
                }
            }
            Phase::Tagged => {
                r.emit(Kind::TaggedTemplate, self.start, Span::default())?;
                self.phase = Phase::Tail;
                Ok(Action::Next)
            }
            Phase::Invalid => Err(Error::InvalidState),
        }
    }

    fn start(&mut self, r: &mut Reader<'_, '_>) -> Result<Action, Error> {
        self.start = r.mark()?;
        let first = r.bump()?;
        self.token = span(first)?;
        match first.raw {
            "new" => {
                if r.eat(".")? {
                    r.expect("target")?;
                    r.emit(Kind::NewTarget, self.start, self.token)?;
                    return Ok(Action::Done);
                }
                self.phase = Phase::New;
                // Only member suffixes bind to the constructor. Its first
                // arguments list belongs to this new expression.
                Ok(expression(17))
            }
            "import" => {
                let args = if r.eat(".")? {
                    let phase = r.bump()?;
                    match phase.raw {
                        "meta" if r.context.module => {
                            r.emit(Kind::ImportMeta, self.start, self.token)?;
                            return Ok(Action::Done);
                        }
                        "defer" => Arguments::Deferred,
                        "source" => Arguments::Source,
                        _ => return Err(Error::Syntax(phase.start)),
                    }
                } else {
                    Arguments::Import
                };
                if !self.allow_call {
                    return Err(Error::Syntax(first.start));
                }
                r.expect("(")?;
                self.argument(r, args)
            }
            "super" => {
                let next = r.peek()?;
                if !(matches!(next.raw, "." | "[") || self.allow_call && next.raw == "(") {
                    return Err(Error::Syntax(next.start));
                }
                r.leaf(Kind::Super, first)?;
                Ok(Action::Done)
            }
            _ if matches!(first.kind, Lexeme::Template | Lexeme::TemplateHead) => self.part(
                r,
                first,
                Template {
                    start: self.start,
                    tagged: false,
                },
            ),
            _ => Err(Error::InvalidState),
        }
    }

    fn tail(&mut self, r: &mut Reader<'_, '_>) -> Result<Action, Error> {
        let token = r.peek()?;
        let optional = token.raw == "?.";
        if optional {
            if !self.allow_call {
                return Err(Error::Syntax(token.start));
            }
            self.chain = true;
            r.bump()?;
        }
        let member = if optional {
            Kind::OptionalMember
        } else {
            Kind::Member
        };
        match r.peek()?.raw {
            "(" if self.allow_call => {
                self.token = span(r.bump()?)?;
                self.arguments(
                    r,
                    if optional {
                        Arguments::Optional
                    } else {
                        Arguments::Call
                    },
                )
            }
            "[" => {
                self.token = span(r.bump()?)?;
                self.phase = Phase::Member(member, true);
                Ok(expression(0))
            }
            raw if optional || raw == "." => {
                if !optional {
                    r.bump()?;
                }
                self.token = span(token)?;
                let name = r.bump()?;
                let kind = if name.kind == Lexeme::Identifier {
                    Kind::PropertyName
                } else if name.kind == Lexeme::PrivateIdentifier
                    && r.node(r.last()?)?.kind != Kind::Super
                {
                    Kind::PrivateIdentifier
                } else {
                    return Err(Error::Syntax(name.start));
                };
                r.leaf(kind, name)?;
                self.phase = Phase::Member(member, false);
                Ok(Action::Next)
            }
            _ if matches!(token.kind, Lexeme::Template | Lexeme::TemplateHead) => {
                // An unparenthesized optional chain cannot tag a template,
                // even with a line terminator before the backtick.
                if self.chain {
                    return Err(Error::Syntax(token.start));
                }
                let start = r.mark()?;
                r.bump()?;
                self.part(
                    r,
                    token,
                    Template {
                        start,
                        tagged: true,
                    },
                )
            }
            _ => {
                if self.chain {
                    r.emit(Kind::Chain, self.start, Span::default())?;
                }
                Ok(Action::Done)
            }
        }
    }

    fn arguments(&mut self, r: &mut Reader<'_, '_>, args: Arguments) -> Result<Action, Error> {
        if r.eat(")")? {
            self.end_arguments(r, args, false)
        } else {
            self.argument(r, args)
        }
    }

    fn argument(&mut self, r: &mut Reader<'_, '_>, args: Arguments) -> Result<Action, Error> {
        let token = r.peek()?;
        if token.raw == "..." {
            if !matches!(args, Arguments::New | Arguments::Optional | Arguments::Call) {
                return Err(Error::Syntax(token.start));
            }
            self.phase = Phase::Spread(args, r.mark()?, span(r.bump()?)?);
        } else {
            self.phase = Phase::Argument(args);
        }
        Ok(expression(1))
    }

    fn end_arguments(
        &mut self,
        r: &mut Reader<'_, '_>,
        args: Arguments,
        trailing: bool,
    ) -> Result<Action, Error> {
        let kind = match args {
            Arguments::New => Kind::New,
            Arguments::Import | Arguments::ImportOptions => Kind::ImportCall,
            Arguments::Source => Kind::SourceImportCall,
            Arguments::Deferred | Arguments::DeferredOptions => Kind::DeferredImportCall,
            Arguments::Optional => Kind::OptionalCall,
            Arguments::Call => Kind::Call,
        };
        let id = r.emit(kind, self.start, self.token)?;
        if trailing {
            r.trailing_comma(id)?;
        }
        if matches!(args, Arguments::Optional | Arguments::Call) {
            self.phase = Phase::Tail;
            Ok(Action::Next)
        } else {
            Ok(Action::Done)
        }
    }

    fn part(
        &mut self,
        r: &mut Reader<'_, '_>,
        part: Token<'_>,
        template: Template,
    ) -> Result<Action, Error> {
        if !template.tagged && part.invalid_template() {
            return Err(Error::Syntax(part.start));
        }
        r.leaf(Kind::TemplatePart, part)?;
        if matches!(part.kind, Lexeme::TemplateHead | Lexeme::TemplateMiddle) {
            self.phase = Phase::Substitution(template);
            Ok(expression(0))
        } else {
            self.phase = Phase::Template(template);
            Ok(Action::Next)
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Start,
    New,
    Tail,
    Member(Kind, bool),
    Spread(Arguments, Mark, Span),
    Argument(Arguments),
    Substitution(Template),
    Template(Template),
    Tagged,
    Invalid,
}

#[derive(Clone, Copy, Debug)]
enum Arguments {
    New,
    Import,
    ImportOptions,
    Source,
    Deferred,
    DeferredOptions,
    Optional,
    Call,
}

#[derive(Clone, Copy, Debug)]
struct Template {
    start: Mark,
    tagged: bool,
}

const fn expression(min: u8) -> Action {
    Action::Call(Rule::Expression {
        min,
        allow_in: true,
    })
}
