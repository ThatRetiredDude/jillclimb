//! Statement grammar. Each step emits at most one node on the parser's explicit stack.
#![no_std]

use core::convert::Infallible;

use jillclimb_lexer::{Kind as TokenKind, Token, identifier_chars};
use jillclimb_parse_core::{
    Action, Error, Form, FunctionKind, GrammarSyntax, Mark, ParseError, Reader, Rule, reserved,
};
use jillclimb_policy::{Budget, Cancellation, Resource};
use jillclimb_syntax::{Id, Kind, Node, Span};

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
            Phase::Start(rule) => self.start(reader, rule),
            Phase::List(kind) => self.list(reader, kind, false),
            Phase::Prologue(kind) => {
                let directive = directive(reader)?;
                if matches!(directive, Some("'use strict'" | "\"use strict\"")) {
                    reader.context.strict = true;
                }
                self.list(reader, kind, directive.is_some())
            }
            Phase::Pass => Ok(Action::Done),
            Phase::Finish(kind) => self.finish(reader, kind),
            Phase::Semicolon(kind) => {
                reader.semicolon()?;
                self.finish(reader, kind)
            }
            Phase::Test(kind) => {
                reader.expect(")")?;
                if kind == Kind::If {
                    self.branch(reader, false)
                } else if kind == Kind::Switch {
                    reader.expect("{")?;
                    self.clause(reader, false)
                } else {
                    Ok(self.call(Rule::Statement, Phase::Finish(kind)))
                }
            }
            Phase::Then => {
                if reader.eat("else")? {
                    self.branch(reader, true)
                } else {
                    self.finish(reader, Kind::If)
                }
            }
            Phase::IfFunction(mark, alternate) => {
                reader.emit(Kind::Block, mark, Span::default())?;
                self.phase = Phase::branch_end(alternate);
                Ok(Action::Next)
            }
            Phase::Do => {
                reader.expect("while")?;
                reader.expect("(")?;
                Ok(self.call(EXPRESSION, Phase::DoTest))
            }
            Phase::DoTest => {
                reader.expect(")")?;
                // §12.10.1 permits insertion here even without a line break.
                reader.eat(";")?;
                self.finish(reader, Kind::DoWhile)
            }
            Phase::Clause(default_seen) => self.clause(reader, default_seen),
            Phase::CaseTest(clause) => {
                reader.expect(":")?;
                self.clause_body(reader, clause)
            }
            Phase::ClauseBody(clause) => self.clause_body(reader, clause),
            Phase::Try => self.try_tail(reader),
            Phase::CatchBinding(mark) => {
                reader.expect(")")?;
                Ok(self.call(Rule::Block, Phase::Catch(mark)))
            }
            Phase::Catch(mark) => {
                reader.emit(Kind::Catch, mark, Span::default())?;
                self.phase = Phase::Finally;
                Ok(Action::Next)
            }
            Phase::Finally => {
                if reader.eat("finally")? {
                    Ok(self.call(Rule::Block, Phase::Finish(Kind::Try)))
                } else {
                    self.finish(reader, Kind::Try)
                }
            }
            Phase::Binding(binding) => {
                if reader.eat("=")? {
                    let expr = Rule::Expression {
                        min: 1,
                        allow_in: binding.declaration.head == Head::Statement,
                    };
                    Ok(self.call(expr, Phase::Initializer(binding)))
                } else {
                    self.end_binding(reader, binding, false)
                }
            }
            Phase::Initializer(binding) => self.end_binding(reader, binding, true),
            Phase::Bindings(decl) => {
                if reader.eat(",")? {
                    self.binding(
                        reader,
                        Declaration {
                            first: false,
                            ..decl
                        },
                    )
                } else if decl.head == Head::Statement {
                    reader.semicolon()?;
                    self.finish(reader, decl.kind)
                } else {
                    reader.emit(decl.kind, decl.mark, Span::default())?;
                    self.phase = Phase::ForHead(decl.head, ForOf::Allowed);
                    Ok(Action::Next)
                }
            }
            Phase::ForHead(head, for_of) => self.for_tail(reader, head, for_of),
            Phase::ForTest => {
                reader.expect(";")?;
                self.for_optional(reader, ")", Phase::Test(Kind::For))
            }
        }
    }

    fn start(&mut self, reader: &mut Reader<'_, '_>, rule: Rule) -> Result<Action, Error> {
        self.mark = reader.mark()?;
        if rule == Rule::Program {
            let kind = if reader.context.module {
                Kind::Module
            } else {
                Kind::Script
            };
            self.list(reader, kind, true)
        } else if matches!(rule, Rule::Block | Rule::Body) {
            reader.expect("{")?;
            self.list(reader, Kind::Block, rule == Rule::Body)
        } else if matches!(rule, Rule::Item | Rule::Statement) {
            self.item(reader, rule == Rule::Item)
        } else {
            Err(Error::InvalidState)
        }
    }

    fn list(
        &mut self,
        reader: &mut Reader<'_, '_>,
        kind: Kind,
        prologue: bool,
    ) -> Result<Action, Error> {
        let next = reader.peek()?;
        if kind == Kind::Block {
            if reader.eat("}")? {
                return self.finish(reader, kind);
            }
        } else if next.kind == TokenKind::Eof {
            reader.bump()?;
            return self.finish(reader, kind);
        }
        if kind == Kind::Module
            && (next.raw == "export"
                || (next.raw == "import" && !matches!(reader.lookahead()?.raw, "(" | ".")))
        {
            return Ok(self.call(Rule::ModuleItem, Phase::List(kind)));
        }
        let phase = if prologue && next.kind == TokenKind::String {
            Phase::Prologue(kind)
        } else {
            Phase::List(kind)
        };
        Ok(self.call(Rule::Item, phase))
    }

    fn item(&mut self, reader: &mut Reader<'_, '_>, list: bool) -> Result<Action, Error> {
        let token = reader.peek()?;
        if (list || token.raw == "var")
            && let Some(kind) = declaration_kind(reader, Head::Statement)?
        {
            return self.declaration(reader, kind, Head::Statement);
        }
        match token.raw {
            "" | "}" | "case" | "default" | "else" | "catch" | "finally" | "export" => {
                Err(Error::Syntax(token.start))
            }
            "{" => {
                reader.bump()?;
                self.list(reader, Kind::Block, false)
            }
            ";" => {
                reader.bump()?;
                self.finish(reader, Kind::Empty)
            }
            "debugger" => {
                reader.bump()?;
                reader.semicolon()?;
                self.finish(reader, Kind::Debugger)
            }
            "with" if reader.context.strict => Err(Error::Syntax(token.start)),
            "with" => self.test(reader, Kind::With),
            "if" => self.test(reader, Kind::If),
            "switch" => self.test(reader, Kind::Switch),
            "while" => self.test(reader, Kind::While),
            "do" => {
                reader.bump()?;
                Ok(self.call(Rule::Statement, Phase::Do))
            }
            "break" => self.jump(reader, Kind::Break),
            "continue" => self.jump(reader, Kind::Continue),
            "return" => self.return_value(reader),
            "throw" => {
                reader.bump()?;
                let next = reader.peek()?;
                if next.newline || matches!(next.raw, "" | "}" | ";") {
                    return Err(Error::Syntax(next.start));
                }
                Ok(self.call(EXPRESSION, Phase::Semicolon(Kind::Throw)))
            }
            "try" => {
                reader.bump()?;
                Ok(self.call(Rule::Block, Phase::Try))
            }
            "class" if list => Ok(self.call(Rule::Class(Form::Declaration), Phase::Pass)),
            "function" if list => Ok(self.call(Rule::Function(Form::Declaration), Phase::Pass)),
            "const" | "class" | "function" => Err(Error::Syntax(token.start)),
            "async" if reader.lookahead()?.raw == "function" && !reader.lookahead()?.newline => {
                if !list {
                    return Err(Error::Syntax(token.start));
                }
                Ok(self.call(Rule::Function(Form::Declaration), Phase::Pass))
            }
            "for" => self.for_head(reader),
            "let" if !list && reader.lookahead()?.raw == "[" => Err(Error::Syntax(token.start)),
            _ if token.kind == TokenKind::Identifier && reader.lookahead()?.raw == ":" => {
                reader.bump()?;
                reader.expect(":")?;
                reader.leaf(Kind::Identifier, token)?;
                // Annex B.3.1 permits an ordinary function after a label.
                let body = if bare_function(reader)? {
                    Rule::Function(Form::Declaration)
                } else {
                    Rule::Statement
                };
                Ok(self.call(body, Phase::Finish(Kind::Label)))
            }
            _ => Ok(self.call(EXPRESSION, Phase::Semicolon(Kind::ExpressionStatement))),
        }
    }

    fn test(&mut self, reader: &mut Reader<'_, '_>, kind: Kind) -> Result<Action, Error> {
        reader.bump()?;
        reader.expect("(")?;
        Ok(self.call(EXPRESSION, Phase::Test(kind)))
    }

    fn branch(&mut self, reader: &mut Reader<'_, '_>, alternate: bool) -> Result<Action, Error> {
        // Annex B.3.3 treats a bare function in either arm as the sole item of a block.
        if bare_function(reader)? {
            let mark = reader.mark()?;
            Ok(self.call(
                Rule::Function(Form::Declaration),
                Phase::IfFunction(mark, alternate),
            ))
        } else {
            Ok(self.call(Rule::Statement, Phase::branch_end(alternate)))
        }
    }

    fn jump(&mut self, reader: &mut Reader<'_, '_>, kind: Kind) -> Result<Action, Error> {
        reader.bump()?;
        let next = reader.peek()?;
        if !next.newline && next.kind == TokenKind::Identifier {
            reader.bump()?;
            reader.leaf(Kind::Identifier, next)?;
            self.phase = Phase::Semicolon(kind);
            Ok(Action::Next)
        } else {
            reader.semicolon()?;
            self.finish(reader, kind)
        }
    }

    fn return_value(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        let token = reader.bump()?;
        if matches!(
            reader.context.function,
            FunctionKind::None | FunctionKind::Field | FunctionKind::StaticBlock
        ) {
            return Err(Error::Syntax(token.start));
        }
        let next = reader.peek()?;
        if next.newline || matches!(next.raw, "" | "}" | ";") {
            reader.semicolon()?;
            self.finish(reader, Kind::Return)
        } else {
            Ok(self.call(EXPRESSION, Phase::Semicolon(Kind::Return)))
        }
    }

    fn clause(&mut self, reader: &mut Reader<'_, '_>, default_seen: bool) -> Result<Action, Error> {
        let mark = reader.mark()?;
        let token = reader.bump()?;
        match token.raw {
            "}" => self.finish(reader, Kind::Switch),
            "case" => {
                let clause = Clause {
                    mark,
                    kind: Kind::Case,
                    default_seen,
                };
                Ok(self.call(EXPRESSION, Phase::CaseTest(clause)))
            }
            "default" if !default_seen => {
                reader.expect(":")?;
                self.clause_body(
                    reader,
                    Clause {
                        mark,
                        kind: Kind::Default,
                        default_seen: true,
                    },
                )
            }
            _ => Err(Error::Syntax(token.start)),
        }
    }

    fn clause_body(
        &mut self,
        reader: &mut Reader<'_, '_>,
        clause: Clause,
    ) -> Result<Action, Error> {
        if matches!(reader.peek()?.raw, "}" | "case" | "default") {
            reader.emit(clause.kind, clause.mark, Span::default())?;
            self.phase = Phase::Clause(clause.default_seen);
            Ok(Action::Next)
        } else {
            Ok(self.call(Rule::Item, Phase::ClauseBody(clause)))
        }
    }

    fn try_tail(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        let mark = reader.mark()?;
        if !reader.eat("catch")? {
            reader.expect("finally")?;
            return Ok(self.call(Rule::Block, Phase::Finish(Kind::Try)));
        }
        if reader.eat("(")? {
            Ok(self.call(Rule::BindingPattern, Phase::CatchBinding(mark)))
        } else {
            Ok(self.call(Rule::Block, Phase::Catch(mark)))
        }
    }

    fn declaration(
        &mut self,
        reader: &mut Reader<'_, '_>,
        kind: Kind,
        head: Head,
    ) -> Result<Action, Error> {
        let mark = reader.mark()?;
        reader.bump()?;
        if kind == Kind::AwaitUsing {
            reader.expect("using")?;
        }
        self.binding(
            reader,
            Declaration {
                kind,
                mark,
                head,
                first: true,
            },
        )
    }

    fn binding(
        &mut self,
        reader: &mut Reader<'_, '_>,
        declaration: Declaration,
    ) -> Result<Action, Error> {
        let token = reader.peek()?;
        let simple = binding_name(token);
        if !simple
            && (!matches!(token.raw, "{" | "[")
                || matches!(declaration.kind, Kind::Using | Kind::AwaitUsing))
        {
            return Err(Error::Syntax(token.start));
        }
        let binding = Binding {
            declaration,
            mark: reader.mark()?,
            simple,
        };
        Ok(self.call(Rule::BindingPattern, Phase::Binding(binding)))
    }

    fn end_binding(
        &mut self,
        reader: &mut Reader<'_, '_>,
        binding: Binding,
        initialized: bool,
    ) -> Result<Action, Error> {
        let decl = binding.declaration;
        let next = reader.peek()?;
        if decl.head != Head::Statement && matches!(next.raw, "in" | "of") {
            // Annex B.3.5 admits a single initialized var identifier in sloppy for-in.
            let legacy = next.raw == "in"
                && decl.kind == Kind::Var
                && binding.simple
                && !reader.context.strict;
            if !decl.first
                || (initialized && !legacy)
                || (next.raw == "in" && matches!(decl.kind, Kind::Using | Kind::AwaitUsing))
            {
                return Err(Error::Syntax(next.start));
            }
        } else if !initialized && (!binding.simple || !matches!(decl.kind, Kind::Var | Kind::Let)) {
            return Err(Error::Syntax(next.start));
        }
        reader.emit(Kind::Binding, binding.mark, Span::default())?;
        self.phase = Phase::Bindings(decl);
        Ok(Action::Next)
    }

    fn for_head(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        reader.bump()?;
        let head = if reader.context.allows_await() && reader.eat("await")? {
            Head::ForAwait
        } else {
            Head::For
        };
        reader.expect("(")?;
        if let Some(kind) = declaration_kind(reader, head)? {
            return self.declaration(reader, kind, head);
        }
        let next = reader.peek()?;
        if next.raw == ";" && head == Head::For {
            return self.for_optional(reader, ";", Phase::ForHead(head, ForOf::Restricted));
        }
        // §14.7.5 restricts only the raw lookahead of an expression head.
        let for_of = if next.raw == "let" {
            ForOf::Restricted
        } else if head != Head::ForAwait && next.raw == "async" && reader.lookahead()?.raw == "of" {
            ForOf::BareAsync
        } else {
            ForOf::Allowed
        };
        let init = Rule::Expression {
            min: 0,
            allow_in: false,
        };
        Ok(self.call(init, Phase::ForHead(head, for_of)))
    }

    fn for_tail(
        &mut self,
        reader: &mut Reader<'_, '_>,
        head: Head,
        for_of: ForOf,
    ) -> Result<Action, Error> {
        let token = reader.bump()?;
        match token.raw {
            ";" if head == Head::For => self.for_optional(reader, ";", Phase::ForTest),
            "in" if head == Head::For => Ok(self.call(EXPRESSION, Phase::Test(Kind::ForIn))),
            "of" => {
                match for_of {
                    ForOf::Allowed => {}
                    ForOf::Restricted => return Err(Error::Syntax(token.start)),
                    ForOf::BareAsync => {
                        return Err(Error::Grammar {
                            offset: token.start,
                            cause: GrammarSyntax::AsyncForOf,
                        });
                    }
                }

                let kind = if head == Head::ForAwait {
                    Kind::ForAwaitOf
                } else {
                    Kind::ForOf
                };
                let rhs = Rule::Expression {
                    min: 1,
                    allow_in: true,
                };
                Ok(self.call(rhs, Phase::Test(kind)))
            }
            _ => Err(Error::Syntax(token.start)),
        }
    }

    /// Keep positions of omitted fields in the three-part head. Its separators
    /// are mandatory; automatic semicolon insertion never applies here.
    fn for_optional(
        &mut self,
        reader: &mut Reader<'_, '_>,
        end: &str,
        phase: Phase,
    ) -> Result<Action, Error> {
        if reader.peek()?.raw == end {
            let mark = reader.mark()?;
            reader.emit(Kind::Empty, mark, Span::default())?;
            self.phase = phase;
            Ok(Action::Next)
        } else {
            Ok(self.call(EXPRESSION, phase))
        }
    }

    const fn call(&mut self, rule: Rule, phase: Phase) -> Action {
        self.phase = phase;
        Action::Call(rule)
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
    Prologue(Kind),
    Pass,
    Finish(Kind),
    Semicolon(Kind),
    Test(Kind),
    Then,
    IfFunction(Mark, bool),
    Do,
    DoTest,
    Clause(bool),
    CaseTest(Clause),
    ClauseBody(Clause),
    Try,
    CatchBinding(Mark),
    Catch(Mark),
    Finally,
    Binding(Binding),
    Initializer(Binding),
    Bindings(Declaration),
    ForHead(Head, ForOf),
    ForTest,
}

impl Phase {
    const fn branch_end(alternate: bool) -> Self {
        if alternate {
            Self::Finish(Kind::If)
        } else {
            Self::Then
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Clause {
    mark: Mark,
    kind: Kind,
    default_seen: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Head {
    Statement,
    For,
    ForAwait,
}

#[derive(Clone, Copy, Debug)]
enum ForOf {
    Allowed,
    Restricted,
    BareAsync,
}

#[derive(Clone, Copy, Debug)]
struct Declaration {
    kind: Kind,
    mark: Mark,
    head: Head,
    first: bool,
}

#[derive(Clone, Copy, Debug)]
struct Binding {
    declaration: Declaration,
    mark: Mark,
    simple: bool,
}

/// Labels and jumps are checked after their enclosing statements have been
/// linked. Each ancestor step and name comparison counts toward parse work.
struct Control<'a> {
    nodes: &'a [Node],
    source: &'a str,
}

impl<'a> Control<'a> {
    fn node(&self, id: Id) -> Result<Node, Error> {
        self.nodes
            .get(id.index())
            .copied()
            .ok_or(Error::InvalidState)
    }

    fn name(&self, child: Id) -> Result<&'a str, Error> {
        self.node(child)?
            .token
            .text(self.source)
            .ok_or(Error::InvalidState)
    }

    fn target<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        mut index: usize,
        statement: Node,
    ) -> Result<(), ParseError<Infallible>>
    where
        H: Cancellation,
    {
        let name = statement.first_child.map(|id| self.name(id)).transpose()?;
        let defines_label = statement.kind == Kind::Label;
        let mut labelled_function = false;
        if defines_label {
            let first = self.node(statement.first_child.ok_or(Error::InvalidState)?)?;
            labelled_function = self.node(first.next.ok_or(Error::InvalidState)?)?.kind
                == Kind::FunctionDeclaration;
        }
        let offset = usize::try_from(statement.span.start).map_err(|_| Error::Overflow)?;
        let mut ancestor = statement.parent;
        let mut iteration = false;
        while let Some(id) = ancestor {
            budget.spend(host, Resource::ParseWork, 1)?;
            if id.index() <= index {
                return Err(Error::InvalidState.into());
            }
            index = id.index();
            let node = self.node(id)?;
            ancestor = node.parent;
            if node.kind.is_function() || node.kind == Kind::StaticBlock {
                break;
            }
            if node.kind == Kind::Label {
                if let Some(name) = name {
                    let other = self.name(node.first_child.ok_or(Error::InvalidState)?)?;
                    let bytes = name.len().checked_add(other.len()).ok_or(Error::Overflow)?;
                    budget.spend(host, Resource::ParseWork, bytes)?;
                    if identifier_chars(name).eq(identifier_chars(other)) {
                        if defines_label || (statement.kind == Kind::Continue && !iteration) {
                            return Err(ParseError::Syntax(offset));
                        }
                        return Ok(());
                    }
                }
                continue;
            }
            // Consecutive labels share the same iteration target. Any other
            // intervening statement, including a block, breaks the chain.
            iteration = matches!(
                node.kind,
                Kind::For
                    | Kind::ForIn
                    | Kind::ForOf
                    | Kind::ForAwaitOf
                    | Kind::DoWhile
                    | Kind::While
            );
            if name.is_none()
                && (iteration || (statement.kind == Kind::Break && node.kind == Kind::Switch))
            {
                return Ok(());
            }
            if labelled_function && (iteration || matches!(node.kind, Kind::If | Kind::With)) {
                return Err(ParseError::Syntax(offset));
            }
            labelled_function = false;
        }
        if defines_label {
            Ok(())
        } else {
            Err(ParseError::Syntax(offset))
        }
    }
}

pub fn check<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    nodes: &[Node],
) -> Result<(), ParseError<Infallible>>
where
    H: Cancellation,
{
    let control = Control { nodes, source };
    for (index, node) in nodes.iter().enumerate() {
        budget.spend(host, Resource::ParseWork, 1)?;
        if matches!(node.kind, Kind::Break | Kind::Continue | Kind::Label) {
            control.target(host, budget, index, *node)?;
        } else if matches!(node.kind, Kind::Using | Kind::AwaitUsing) {
            let parent = control.node(node.parent.ok_or(Error::InvalidState)?)?;
            if matches!(parent.kind, Kind::Script | Kind::Case | Kind::Default) {
                return Err(ParseError::Syntax(
                    usize::try_from(node.span.start).map_err(|_| Error::Overflow)?,
                ));
            }
        }
    }
    Ok(())
}

fn binding_name(token: Token<'_>) -> bool {
    token.kind == TokenKind::Identifier && !reserved(token.raw)
}

fn declaration_kind(reader: &mut Reader<'_, '_>, head: Head) -> Result<Option<Kind>, Error> {
    match reader.peek()?.raw {
        "var" => Ok(Some(Kind::Var)),
        "const" => Ok(Some(Kind::Const)),
        "let" => {
            let next = reader.lookahead()?;
            Ok((matches!(next.raw, "[" | "{") || binding_name(next)).then_some(Kind::Let))
        }
        "using" => {
            let next = reader.lookahead()?;
            // In "for (using of rhs)" the target is the identifier "using".
            // A three-part head can instead declare a binding called "of".
            let declaration = !next.newline
                && binding_name(next)
                && (head == Head::Statement || next.raw != "of" || reader.lookahead2()?.raw == "=");
            Ok(declaration.then_some(Kind::Using))
        }
        "await" if reader.context.allows_await() => {
            let next = reader.lookahead()?;
            if next.raw != "using" || next.newline {
                return Ok(None);
            }
            let name = reader.lookahead2()?;
            Ok((!name.newline && binding_name(name)).then_some(Kind::AwaitUsing))
        }
        _ => Ok(None),
    }
}

fn directive<'s>(reader: &Reader<'s, '_>) -> Result<Option<&'s str>, Error> {
    let stmt = reader.node(reader.last()?)?;
    if stmt.kind != Kind::ExpressionStatement {
        return Ok(None);
    }
    let expr = reader.node(stmt.first_child.ok_or(Error::InvalidState)?)?;
    if expr.kind == Kind::String {
        Ok(Some(reader.text(expr.token)?))
    } else {
        Ok(None)
    }
}

fn bare_function(reader: &mut Reader<'_, '_>) -> Result<bool, Error> {
    Ok(
        !reader.context.strict
            && reader.peek()?.raw == "function"
            && reader.lookahead()?.raw != "*",
    )
}
