//! Statement grammar. Each step emits at most one node on the parser's explicit stack.
#![no_std]

use core::convert::Infallible;

use jillclimb_lexer::{Kind as TokenKind, Token, identifier_char};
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

/// The grammar emits statements in postorder. A label's subtree is a
/// contiguous interval ending at its own ID, so visiting IDs in reverse
/// puts an enclosing label before any jump that could refer to it.
struct Control<'a> {
    nodes: &'a mut [Node],
    source: &'a str,
}

impl Control<'_> {
    fn node(&self, id: Id) -> Result<Node, Error> {
        self.nodes
            .get(id.index())
            .copied()
            .ok_or(Error::InvalidState)
    }

    fn slot(&mut self, id: Id) -> Result<&mut Node, Error> {
        self.nodes.get_mut(id.index()).ok_or(Error::InvalidState)
    }

    fn name(&mut self, id: Id) -> Result<&mut Node, Error> {
        self.slot(self.node(id)?.first_child.ok_or(Error::InvalidState)?)
    }

    /// Each body visits its immediate statements, skipping nested bodies
    /// by their subtree boundaries. In descending order a loop or switch
    /// covers every later visit down to its left endpoint. An outer range
    /// always outlasts a nested one.
    async fn body(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        mut end: usize,
        start: u32,
    ) -> Result<(), ParseError<Infallible>> {
        let mut names = Group::default();
        let mut loop_start = end;
        let mut break_start = end;
        let start = usize::try_from(start).map_err(|_| Error::Overflow)?;
        while end > start {
            budget.guest_step(host).await?;
            budget.spend(host, Resource::ParseWork, 1)?;
            end = end.checked_sub(1).ok_or(Error::Overflow)?;
            let id = Id::new(end).ok_or(Error::Overflow)?;
            let node = self.node(id)?;
            let left = usize::try_from(node.subtree_start).map_err(|_| Error::Overflow)?;
            if left > end || left < start {
                return Err(Error::InvalidState.into());
            }
            if boundary(node.kind) {
                end = left;
            } else if iteration(node.kind) {
                loop_start = loop_start.min(left);
                break_start = break_start.min(left);
            } else if node.kind == Kind::Switch {
                break_start = break_start.min(left);
            } else if matches!(node.kind, Kind::Label | Kind::Break | Kind::Continue) {
                if let Some(name) = node.first_child {
                    // These statements carry no operator token. Use that
                    // span as a cursor; never edit the identifier itself.
                    self.slot(id)?.token = self.node(name)?.token;
                    names.push(self, id)?;
                } else if node.kind == Kind::Label {
                    return Err(Error::InvalidState.into());
                } else if (node.kind == Kind::Break && end < break_start)
                    || (node.kind == Kind::Continue && end < loop_start)
                {
                    return Err(syntax(node));
                }
            }
        }
        let mut pending = names.first;
        while let Some(first) = pending {
            pending = self.name(first)?.scratch.take();
            self.split(host, budget, first, &mut pending).await?;
        }
        Ok(())
    }

    /// Partition equal prefixes on one differing bit of the next scalar.
    /// Whenever all scalars match, consume them. Thus each scalar, even a
    /// Unicode escape, is visited at most 21 splits plus one advance. The
    /// stable partitions keep enclosing labels before their jumps.
    async fn split(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        first: Id,
        pending: &mut Option<Id>,
    ) -> Result<(), ParseError<Infallible>> {
        // A singleton already has a unique spelling among these statements.
        let mut next = self.node(first)?.scratch.map(|_| first);
        let mut sample = 0;
        let mut difference = 0;
        while let Some(id) = next {
            budget.guest_step(host).await?;
            budget.spend(host, Resource::ParseWork, 1)?;
            let node = self.node(id)?;
            let (point, _) = self.symbol(host, budget, node)?;
            if id != first {
                difference |= point ^ sample;
            }
            sample = point;
            next = node.scratch;
        }
        let mask = 1_u32.checked_shl(difference.trailing_zeros()).unwrap_or(0);
        let complete = difference == 0 && sample == 0;
        let mut zero = Group::default();
        let mut one = Group::default();
        let mut label = None;
        let mut next = Some(first);
        while let Some(id) = next {
            budget.guest_step(host).await?;
            budget.spend(host, Resource::ParseWork, 1)?;
            let node = self.node(id)?;
            next = self.slot(id)?.scratch.take();
            if complete {
                self.slot(id)?.token = Span::default();
                if node.kind == Kind::Label {
                    if label.is_some_and(|(start, _)| id.index() >= start) {
                        return Err(syntax(node));
                    }
                    label = Some((
                        usize::try_from(node.subtree_start).map_err(|_| Error::Overflow)?,
                        id,
                    ));
                } else {
                    let Some((_, target)) = label.filter(|(start, _)| id.index() >= *start) else {
                        return Err(syntax(node));
                    };
                    if node.kind == Kind::Continue {
                        // Check the entire chain of labels once in postorder.
                        self.name(target)?.scratch = Some(id);
                    }
                }
            } else {
                let (point, start) = self.symbol(host, budget, node)?;
                if difference == 0 {
                    self.slot(id)?.token.start = start;
                }
                if point & mask == 0 {
                    zero.push(self, id)?;
                } else {
                    one.push(self, id)?;
                }
            }
        }
        for group in [zero, one] {
            if let Some(head) = group.first {
                self.name(head)?.scratch = pending.replace(head);
            }
        }
        Ok(())
    }

    fn symbol(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        node: Node,
    ) -> Result<(u32, u32), ParseError<Infallible>> {
        let raw = node.token.text(self.source).ok_or(Error::InvalidState)?;
        if raw.is_empty() {
            // U+0000 cannot occur in an identifier.
            return Ok((0, node.token.end));
        }
        let mut chars = raw.chars();
        let point = identifier_char(&mut chars).ok_or(Error::InvalidState)?;
        let size = raw
            .len()
            .checked_sub(chars.as_str().len())
            .ok_or(Error::Overflow)?;
        budget.spend(host, Resource::ParseWork, size)?;
        let start = node
            .token
            .start
            .checked_add(u32::try_from(size).map_err(|_| Error::Overflow)?)
            .ok_or(Error::Overflow)?;
        Ok((u32::from(point), start))
    }
}

/// Statement scratch links entries of a single group. Its first
/// identifier's scratch links the pending groups, avoiding recursion.
#[derive(Default)]
struct Group {
    first: Option<Id>,
    last: Option<Id>,
}

impl Group {
    fn push(&mut self, control: &mut Control<'_>, id: Id) -> Result<(), Error> {
        if let Some(last) = self.last {
            if last <= id {
                return Err(Error::InvalidState);
            }
            control.slot(last)?.scratch = Some(id);
        } else {
            self.first = Some(id);
        }
        self.last = Some(id);
        Ok(())
    }
}

const fn iteration(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::For | Kind::ForIn | Kind::ForOf | Kind::ForAwaitOf | Kind::DoWhile | Kind::While
    )
}

const fn boundary(kind: Kind) -> bool {
    kind.is_function() || matches!(kind, Kind::StaticBlock | Kind::Module | Kind::Script)
}

fn syntax(node: Node) -> ParseError<Infallible> {
    match usize::try_from(node.span.start) {
        Ok(offset) => ParseError::Syntax(offset),
        Err(_) => Error::Overflow.into(),
    }
}

pub async fn check<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    nodes: &mut [Node],
) -> Result<(), ParseError<Infallible>>
where
    H: Cancellation,
{
    let mut control = Control { nodes, source };
    let mut labelled = false;
    let mut has_control = false;
    for index in 0..control.nodes.len() {
        budget.guest_step(host).await?;
        budget.spend(host, Resource::ParseWork, 1)?;
        let node = control.node(Id::new(index).ok_or(Error::Overflow)?)?;
        has_control |= matches!(node.kind, Kind::Break | Kind::Continue | Kind::Label);
        if has_control && boundary(node.kind) {
            control
                .body(host, budget, index, node.subtree_start)
                .await?;
        } else if matches!(node.kind, Kind::Using | Kind::AwaitUsing) {
            let parent = control.node(node.parent.ok_or(Error::InvalidState)?)?;
            if matches!(parent.kind, Kind::Script | Kind::Case | Kind::Default) {
                return Err(syntax(node));
            }
        }
        labelled |= node.kind == Kind::Label;
    }
    if labelled {
        // Consecutive labels immediately follow their shared statement.
        // Intervening blocks, including those containing a loop, break the chain.
        let mut body = Kind::Empty;
        for index in 0..control.nodes.len() {
            budget.guest_step(host).await?;
            budget.spend(host, Resource::ParseWork, 1)?;
            let id = Id::new(index).ok_or(Error::Overflow)?;
            let node = control.node(id)?;
            if node.kind != Kind::Label {
                body = node.kind;
                continue;
            }
            if let Some(jump) = control.name(id)?.scratch.take()
                && !iteration(body)
            {
                return Err(syntax(control.node(jump)?));
            }
            if body == Kind::FunctionDeclaration {
                let parent = control.node(node.parent.ok_or(Error::InvalidState)?)?;
                if iteration(parent.kind) || matches!(parent.kind, Kind::If | Kind::With) {
                    return Err(syntax(node));
                }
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
