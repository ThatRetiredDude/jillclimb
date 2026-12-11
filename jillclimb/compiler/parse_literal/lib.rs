//! Array and object initializers, property names, and destructuring cover grammar.

#![no_std]

use core::convert::Infallible;

use jillclimb_parse_core::{Action, Error, GrammarSyntax, Mark, ParseError, Reader, Rule};
use jillclimb_parse_name::{Method, method_prefix, static_name};
use jillclimb_policy::{Budget, Cancellation, Resource};
use jillclimb_syntax::{Id, Kind, Node, Span};

// Each element, spread operand, property value and computed name is an
// AssignmentExpression[+In], including inside a for-loop initializer.
const VALUE: Rule = Rule::Expression {
    min: 1,
    allow_in: true,
};

#[derive(Clone, Copy, Debug)]
pub struct State {
    phase: Phase,
    start: Mark,
    kind: Kind,
}

impl State {
    pub fn new(rule: Rule) -> Self {
        Self {
            phase: Phase::Start(rule),
            start: Mark::default(),
            kind: Kind::Empty,
        }
    }

    pub fn step(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        match self.phase {
            Phase::Start(rule) => self.start(reader, rule),
            Phase::Computed => {
                reader.expect("]")?;
                reader.emit(Kind::ComputedName, self.start, Span::default())?;
                Ok(Action::Done)
            }
            Phase::Item => self.item(reader),
            Phase::Key(mark, method) => self.key(reader, mark, method),
            Phase::Finish(mark, kind) => {
                reader.emit(kind, mark, Span::default())?;
                self.phase = if kind == Kind::DefaultValue {
                    Phase::Finish(mark, Kind::Shorthand)
                } else {
                    Phase::Separator
                };
                Ok(Action::Next)
            }
            Phase::Separator => {
                let comma = reader.eat(",")?;
                if comma && reader.peek()?.raw != self.delimiter() {
                    self.phase = Phase::Item;
                    Ok(Action::Next)
                } else {
                    self.close(reader, comma)
                }
            }
        }
    }

    fn start(&mut self, reader: &mut Reader<'_, '_>, rule: Rule) -> Result<Action, Error> {
        self.start = reader.mark()?;
        let token = reader.bump()?;
        if rule == Rule::PropertyName {
            if token.raw == "[" {
                self.phase = Phase::Computed;
                return Ok(Action::Call(VALUE));
            }
            let kind = match token.kind {
                jillclimb_lexer::Kind::Identifier => Kind::PropertyName,
                jillclimb_lexer::Kind::String => Kind::String,
                jillclimb_lexer::Kind::Number => Kind::Number,
                jillclimb_lexer::Kind::BigInt => Kind::BigInt,
                jillclimb_lexer::Kind::Eof
                | jillclimb_lexer::Kind::Punctuator
                | jillclimb_lexer::Kind::PrivateIdentifier
                | jillclimb_lexer::Kind::RegExp
                | jillclimb_lexer::Kind::Template
                | jillclimb_lexer::Kind::TemplateHead
                | jillclimb_lexer::Kind::TemplateMiddle
                | jillclimb_lexer::Kind::TemplateTail => return Err(Error::Syntax(token.start)),
            };
            reader.leaf(kind, token)?;
            return Ok(Action::Done);
        }
        self.kind = match (rule, token.raw) {
            (Rule::Object, "{") => Kind::Object,
            (Rule::Array, "[") => Kind::Array,
            (Rule::BindingPattern, "{") => Kind::ObjectBinding,
            (Rule::BindingPattern, "[") => Kind::ArrayBinding,
            (Rule::BindingPattern, _) if token.kind == jillclimb_lexer::Kind::Identifier => {
                reader.leaf(Kind::BindingIdentifier, token)?;
                return Ok(Action::Done);
            }
            _ => return Err(Error::Syntax(token.start)),
        };
        self.phase = Phase::Item;
        Ok(Action::Next)
    }

    const fn delimiter(&self) -> &'static str {
        if matches!(self.kind, Kind::Object | Kind::ObjectBinding) {
            "}"
        } else {
            "]"
        }
    }

    fn close(&self, reader: &mut Reader<'_, '_>, comma: bool) -> Result<Action, Error> {
        reader.expect(self.delimiter())?;
        let parent = reader.emit(self.kind, self.start, Span::default())?;
        if comma {
            reader.trailing_comma(parent)?;
        }
        Ok(Action::Done)
    }

    fn item(&mut self, reader: &mut Reader<'_, '_>) -> Result<Action, Error> {
        if reader.peek()?.raw == self.delimiter() {
            return self.close(reader, false);
        }
        let mark = reader.mark()?;
        if reader.eat("...")? {
            self.phase = Phase::Finish(mark, Kind::Spread);
            return Ok(Action::Call(VALUE));
        }
        if matches!(self.kind, Kind::Object | Kind::ObjectBinding) {
            self.phase = Phase::Key(mark, method_prefix(reader)?);
            return Ok(Action::Call(Rule::PropertyName));
        }
        if reader.eat(",")? {
            reader.emit(Kind::Hole, mark, Span::default())?;
            return Ok(Action::Next);
        }
        self.phase = Phase::Separator;
        Ok(Action::Call(VALUE))
    }

    fn key(
        &mut self,
        reader: &mut Reader<'_, '_>,
        mark: Mark,
        method: Method,
    ) -> Result<Action, Error> {
        let next = reader.peek()?;
        if next.raw == "(" {
            self.phase = Phase::Finish(mark, method.kind());
            return Ok(Action::Call(Rule::Method(method.function())));
        }
        if method != Method::Ordinary {
            return Err(Error::Syntax(next.start));
        }
        if reader.eat(":")? {
            self.phase = Phase::Finish(mark, Kind::Property);
            return Ok(Action::Call(VALUE));
        }
        let key = reader.last()?;
        if reader.node(key)?.kind != Kind::PropertyName {
            return Err(Error::Syntax(next.start));
        }
        reader.set_kind(key, Kind::Identifier)?;
        if reader.eat("=")? {
            // CoverInitializedName is legal only in a pattern.
            self.phase = Phase::Finish(mark, Kind::DefaultValue);
            Ok(Action::Call(VALUE))
        } else {
            self.phase = Phase::Finish(mark, Kind::Shorthand);
            Ok(Action::Next)
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Start(Rule),
    Computed,
    Item,
    Key(Mark, Method),
    Finish(Mark, Kind),
    Separator,
}

struct Resolver<'a, H> {
    source: &'a str,
    nodes: &'a mut [Node],
    host: &'a H,
    budget: &'a mut Budget,
    invalid_yield: Option<InvalidYield>,
}

impl<H: Cancellation> Resolver<'_, H> {
    fn node(&mut self, id: Id) -> Result<Node, ParseError<Infallible>> {
        self.budget.spend(self.host, Resource::ParseWork, 1)?;
        let node = *self.nodes.get(id.index()).ok_or(Error::InvalidState)?;
        if node.first_child.is_some_and(|child| child >= id)
            || node.next.is_some_and(|next| next <= id)
        {
            return Err(Error::InvalidState.into());
        }
        Ok(node)
    }

    fn classify(&mut self, id: Id, kind: Kind) -> Result<(), Error> {
        self.nodes
            .get_mut(id.index())
            .ok_or(Error::InvalidState)?
            .kind = kind;
        Ok(())
    }

    fn token(&self, node: Node) -> Result<&str, Error> {
        node.token.text(self.source).ok_or(Error::InvalidState)
    }

    fn name(&mut self, node: Node, name: &str) -> Result<bool, ParseError<Infallible>> {
        let bytes = self.token(node)?.len();
        self.budget.spend(self.host, Resource::ParseWork, bytes)?;
        Ok(static_name(self.source, node, name)?)
    }

    fn visit(&mut self, node: Node) -> Result<(), ParseError<Infallible>> {
        let kind = node.kind;
        if kind == Kind::Object {
            self.object(node)?;
        } else if matches!(
            kind,
            Kind::ArrayBinding | Kind::ObjectBinding | Kind::Parameters
        ) {
            self.pattern(node, Target::Binding)?;
        } else if matches!(kind, Kind::ArrayPattern | Kind::ObjectPattern) {
            self.pattern(node, Target::Pattern)?;
        } else if kind == Kind::Assignment {
            let mode = match self.token(node)? {
                "=" => Target::Assignment,
                "&&=" | "||=" | "??=" => Target::Simple,
                _ => Target::Update,
            };
            self.target(first(node)?, mode)?;
        } else if matches!(kind, Kind::PrefixUpdate | Kind::PostfixUpdate) {
            self.target(first(node)?, Target::Update)?;
        } else if matches!(kind, Kind::ForIn | Kind::ForOf | Kind::ForAwaitOf) {
            let lhs = first(node)?;
            if !matches!(
                self.node(lhs)?.kind,
                Kind::Var | Kind::Let | Kind::Const | Kind::Using | Kind::AwaitUsing
            ) {
                self.target(lhs, Target::Iteration)?;
            }
        }
        Ok(())
    }

    // The object-initializer early errors do not apply when the same
    // production covers an assignment or binding pattern (ECMA-262 §13.2.5).
    fn object(&mut self, node: Node) -> Result<(), ParseError<Infallible>> {
        let mut proto = false;
        let mut item = node.first_child;
        while let Some(id) = item {
            let property = self.node(id)?;
            item = property.next;
            if property.kind == Kind::Property {
                let key = self.node(first(property)?)?;
                if matches!(key.kind, Kind::PropertyName | Kind::String)
                    && self.name(key, "__proto__")?
                {
                    if proto {
                        return Err(invalid(key).into());
                    }
                    proto = true;
                    self.classify(id, Kind::PrototypeSetter)?;
                }
            } else if property.kind == Kind::Shorthand
                && self.node(first(property)?)?.kind == Kind::DefaultValue
            {
                return Err(diagnostic(property, GrammarSyntax::ShorthandInitializer).into());
            }
        }
        Ok(())
    }

    fn pattern(&mut self, node: Node, mode: Target) -> Result<(), ParseError<Infallible>> {
        let object = matches!(node.kind, Kind::ObjectPattern | Kind::ObjectBinding);
        let mut item = node.first_child;
        while let Some(id) = item {
            let child = self.node(id)?;
            item = child.next;
            if matches!(child.kind, Kind::Spread | Kind::Rest) {
                if item.is_some() || node.trailing_comma {
                    if node.kind == Kind::ArrayPattern {
                        return Err(diagnostic(child, GrammarSyntax::ArrayRestComma).into());
                    }
                    return Err(invalid(child).into());
                }
                if node.kind == Kind::ArrayPattern {
                    let target = self.node(first(child)?)?;
                    if target.kind == Kind::Assignment && self.token(target)? == "=" {
                        return Err(diagnostic(target, GrammarSyntax::ArrayRestInitializer).into());
                    }
                }
                self.classify(id, Kind::Rest)?;
                // Object rest requires a single name or simple reference.
                // Array and formal parameter rest allow nested patterns.
                let rest = if node.kind == Kind::ObjectPattern {
                    Target::Simple
                } else if node.kind == Kind::ObjectBinding {
                    Target::Name
                } else {
                    mode
                };
                return self.target(first(child)?, rest);
            }
            let element = if object {
                if child.kind == Kind::Property {
                    self.node(first(child)?)?.next.ok_or(Error::InvalidState)?
                } else if child.kind == Kind::Shorthand {
                    first(child)?
                } else {
                    return Err(invalid(child).into());
                }
            } else if child.kind == Kind::Hole && node.kind != Kind::Parameters {
                continue;
            } else {
                id
            };
            let value = self.node(element)?;
            if value.kind == Kind::DefaultValue
                || (value.kind == Kind::Assignment && self.token(value)? == "=")
            {
                self.classify(element, Kind::DefaultValue)?;
                self.target(first(value)?, mode)?;
            } else {
                self.target(element, mode)?;
            }
        }
        Ok(())
    }

    // Grouping preserves references and Annex B.3.9 call targets, but
    // a parenthesized literal cannot cover an assignment pattern.
    fn target(&mut self, mut id: Id, mut mode: Target) -> Result<(), ParseError<Infallible>> {
        let iteration = mode == Target::Iteration;
        let mut node = self.node(id)?;
        while node.kind == Kind::Group {
            mode = match mode {
                Target::Iteration | Target::Assignment | Target::Update => Target::Update,
                Target::Pattern | Target::Simple => Target::Simple,
                Target::Binding | Target::Name => return Err(invalid(node).into()),
            };
            id = first(node)?;
            node = self.node(id)?;
        }
        let kind = match (mode, node.kind) {
            (Target::Binding | Target::Name, Kind::Identifier | Kind::BindingIdentifier) => {
                Kind::BindingIdentifier
            }
            (Target::Binding, Kind::Array | Kind::ArrayBinding) => Kind::ArrayBinding,
            (Target::Binding, Kind::Object | Kind::ObjectBinding) => Kind::ObjectBinding,
            (Target::Binding | Target::Name, _) => return Err(invalid(node).into()),
            (Target::Iteration | Target::Assignment | Target::Pattern, Kind::Array) => {
                Kind::ArrayPattern
            }
            (Target::Iteration | Target::Assignment | Target::Pattern, Kind::Object) => {
                Kind::ObjectPattern
            }
            (Target::Iteration | Target::Assignment | Target::Update, Kind::Call)
                if !node.strict && self.node(first(node)?)?.kind != Kind::Super =>
            {
                return Ok(());
            }
            (_, Kind::Member) => return Ok(()),
            (_, Kind::Identifier) => {
                if node.strict {
                    self.strict_target(node)?;
                }
                return Ok(());
            }
            (Target::Pattern, Kind::Yield | Kind::YieldStar) if node.first_child.is_some() => {
                // A yield operand is an AssignmentExpression even inside a
                // cover pattern. Check it once in the usual reverse pass
                // before reporting the invalid target.
                self.invalid_yield.get_or_insert(InvalidYield {
                    first: usize::try_from(node.subtree_start).map_err(|_| Error::Overflow)?,
                    offset: usize::try_from(node.span.start).map_err(|_| Error::Overflow)?,
                });
                return Ok(());
            }
            _ if iteration => return Err(diagnostic(node, GrammarSyntax::InvalidForTarget).into()),
            (Target::Pattern, _) => {
                return Err(diagnostic(node, GrammarSyntax::InvalidPatternTarget).into());
            }
            _ => return Err(invalid(node).into()),
        };
        self.classify(id, kind)?;
        Ok(())
    }

    fn strict_target(&mut self, node: Node) -> Result<(), ParseError<Infallible>> {
        let eval = self.name(node, "eval")?;
        if !eval && !self.name(node, "arguments")? {
            return Ok(());
        }
        let shorthand_initializer = if let Some(parent) = node.parent {
            let parent = self.node(parent)?;
            parent.kind == Kind::DefaultValue
                && self.node(parent.parent.ok_or(Error::InvalidState)?)?.kind == Kind::Shorthand
        } else {
            false
        };
        let cause = if eval {
            GrammarSyntax::StrictEval {
                shorthand_initializer,
            }
        } else {
            GrammarSyntax::StrictArguments {
                shorthand_initializer,
            }
        };
        Err(diagnostic(node, cause).into())
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Target {
    Binding,
    Name,
    Assignment,
    Iteration,
    Update,
    Pattern,
    Simple,
}

struct InvalidYield {
    first: usize,
    offset: usize,
}

/// Resolve cover grammar after strictness propagation and before checking
/// scopes. Parents precede children in this reverse pass. Only target edges
/// inherit pattern context, never computed names, receivers, or initializers.
pub fn resolve<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    nodes: &mut [Node],
) -> Result<(), ParseError<Infallible>>
where
    H: Cancellation,
{
    let mut resolver = Resolver {
        source,
        nodes,
        host,
        budget,
        invalid_yield: None,
    };
    for index in (0..resolver.nodes.len()).rev() {
        let node = resolver.node(Id::new(index).ok_or(Error::Overflow)?)?;
        resolver.visit(node)?;
        if let Some(rejected) = &resolver.invalid_yield
            && index <= rejected.first
        {
            return Err(ParseError::Grammar {
                offset: rejected.offset,
                cause: GrammarSyntax::InvalidPatternTarget,
            });
        }
    }
    Ok(())
}

fn first(node: Node) -> Result<Id, Error> {
    node.first_child.ok_or(Error::InvalidState)
}

fn invalid(node: Node) -> Error {
    match usize::try_from(node.span.start) {
        Ok(position) => Error::Syntax(position),
        Err(_) => Error::Overflow,
    }
}

fn diagnostic(node: Node, cause: GrammarSyntax) -> Error {
    match usize::try_from(node.span.start) {
        Ok(offset) => Error::Grammar { offset, cause },
        Err(_) => Error::Overflow,
    }
}
