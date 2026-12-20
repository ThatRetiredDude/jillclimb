//! Shared operations for grammar productions on the explicit parser stack.

#![no_std]

use core::convert::Infallible;
use core::fmt;

use jillclimb_lexer::{Goal, Lexer, Token};
use jillclimb_policy::{Fault, Stop};
use jillclimb_syntax::{Id, Kind, Legacy, Node, Span};

pub use jillclimb_lexer::LiteralSyntax;
pub use jillclimb_regexp_text::Syntax as RegExpSyntax;

/// One grammar step sees the existing forest and may append one root. The
/// driver reserves space after the step, with no borrow of either host buffer.
pub struct Reader<'s, 'n> {
    pub context: Context,
    cursor: &'n mut Cursor<'s>,
    nodes: &'n mut [Node],
    pending: Option<Node>,
}

impl<'s, 'n> Reader<'s, 'n> {
    pub const fn new(context: Context, cursor: &'n mut Cursor<'s>, nodes: &'n mut [Node]) -> Self {
        Self {
            context,
            cursor,
            nodes,
            pending: None,
        }
    }

    pub const fn finish(self) -> Option<Node> {
        self.pending
    }

    pub fn peek(&mut self) -> Result<Token<'s>, Error> {
        self.cursor.peek().map(|next| next.token)
    }

    pub fn lookahead(&mut self) -> Result<Token<'s>, Error> {
        let next = self.cursor.peek()?;
        if let Some(after) = self.cursor.after {
            return Ok(after.token);
        }
        let after = Lookahead::new(next.lexer)?;
        self.cursor.after = Some(after);
        Ok(after.token)
    }

    pub fn lookahead2(&mut self) -> Result<Token<'s>, Error> {
        self.lookahead()?;
        if let Some(third) = self.cursor.third {
            return Ok(third.token);
        }
        let after = self.cursor.after.ok_or(Error::InvalidState)?;
        let third = Lookahead::new(after.lexer)?;
        self.cursor.third = Some(third);
        Ok(third.token)
    }

    pub fn bump(&mut self) -> Result<Token<'s>, Error> {
        self.scan(Goal::Div)
    }

    pub fn scan(&mut self, goal: Goal) -> Result<Token<'s>, Error> {
        if let Some(next) = self.cursor.next.take() {
            if goal == Goal::Div || !matches!(next.token.raw, "/" | "/=" | "}") {
                self.cursor.lexer = next.lexer;
                self.cursor.next = self.cursor.after.take();
                self.cursor.after = self.cursor.third.take();
                return Ok(next.token);
            }
            self.cursor.after = None;
            self.cursor.third = None;
        }
        Ok(self.cursor.lexer.scan(goal)?)
    }

    pub fn eat(&mut self, raw: &str) -> Result<bool, Error> {
        if self.peek()?.raw != raw {
            return Ok(false);
        }
        self.bump()?;
        Ok(true)
    }

    pub fn expect(&mut self, raw: &str) -> Result<Token<'s>, Error> {
        let token = self.bump()?;
        if token.raw == raw {
            Ok(token)
        } else {
            Err(Error::Syntax(token.start))
        }
    }

    /// Call only at the end of a production eligible for automatic insertion.
    pub fn semicolon(&mut self) -> Result<(), Error> {
        let next = self.peek()?;
        if self.eat(";")?
            || next.newline
            || next.raw == "}"
            || next.kind == jillclimb_lexer::Kind::Eof
        {
            Ok(())
        } else {
            Err(Error::Syntax(next.start))
        }
    }

    pub const fn position(&self) -> usize {
        self.cursor.lexer.position()
    }

    pub fn text(&self, span: Span) -> Result<&'s str, Error> {
        span.text(self.cursor.source).ok_or(Error::InvalidState)
    }

    pub const fn source(&self) -> &'s str {
        self.cursor.source
    }

    pub fn mark(&mut self) -> Result<Mark, Error> {
        let count = self
            .nodes
            .len()
            .checked_add(usize::from(self.pending.is_some()))
            .ok_or(Error::Overflow)?;
        Ok(Mark {
            index: offset(count)?,
            start: offset(self.peek()?.start)?,
        })
    }

    pub fn last(&self) -> Result<Id, Error> {
        let index = if self.pending.is_some() {
            self.nodes.len()
        } else {
            self.nodes.len().checked_sub(1).ok_or(Error::InvalidState)?
        };
        Id::new(index).ok_or(Error::Overflow)
    }

    pub fn node(&self, id: Id) -> Result<Node, Error> {
        if id.index() == self.nodes.len() {
            return self.pending.ok_or(Error::InvalidState);
        }
        self.nodes
            .get(id.index())
            .copied()
            .ok_or(Error::InvalidState)
    }

    fn node_mut(&mut self, id: Id) -> Result<&mut Node, Error> {
        if id.index() == self.nodes.len() {
            return self.pending.as_mut().ok_or(Error::InvalidState);
        }
        self.nodes.get_mut(id.index()).ok_or(Error::InvalidState)
    }

    pub fn set_kind(&mut self, id: Id, kind: Kind) -> Result<(), Error> {
        self.node_mut(id)?.kind = kind;
        Ok(())
    }

    pub fn trailing_comma(&mut self, id: Id) -> Result<(), Error> {
        self.node_mut(id)?.trailing_comma = true;
        Ok(())
    }

    pub fn leaf(&mut self, kind: Kind, token: Token<'_>) -> Result<Id, Error> {
        let range = span(token)?;
        self.append(Node {
            kind,
            span: range,
            token: range,
            strict: self.context.strict,
            legacy: if token.legacy {
                Legacy::StrictError
            } else {
                Legacy::None
            },
            subtree_start: offset(self.nodes.len())?,
            ..Node::default()
        })
    }

    /// The roots since the mark become children. Visit only immediate roots,
    /// skipping their descendants, so each edge is linked once.
    pub fn emit(&mut self, kind: Kind, mark: Mark, token: Span) -> Result<Id, Error> {
        let mut end = self.nodes.len();
        let parent = Id::new(end).ok_or(Error::Overflow)?;
        let start = usize::try_from(mark.index).map_err(|_| Error::Overflow)?;
        if start > end || self.pending.is_some() {
            return Err(Error::InvalidState);
        }
        let mut first_child = None;
        while end > start {
            let index = end.checked_sub(1).ok_or(Error::InvalidState)?;
            let child = self.nodes.get_mut(index).ok_or(Error::InvalidState)?;
            end = usize::try_from(child.subtree_start).map_err(|_| Error::Overflow)?;
            if end < start || end > index || child.parent.is_some() {
                return Err(Error::InvalidState);
            }
            child.parent = Some(parent);
            child.next = first_child;
            first_child = Some(Id::new(index).ok_or(Error::Overflow)?);
        }
        let span = Span {
            start: mark.start,
            end: offset(self.position())?.max(mark.start),
        };
        self.append(Node {
            kind,
            span,
            token,
            first_child,
            strict: self.context.strict,
            subtree_start: mark.index,
            ..Node::default()
        })
    }

    fn append(&mut self, node: Node) -> Result<Id, Error> {
        if self.pending.is_some() {
            return Err(Error::InvalidState);
        }
        let id = Id::new(self.nodes.len()).ok_or(Error::Overflow)?;
        self.pending = Some(node);
        Ok(id)
    }
}

/// Lookahead is shared across frames. Unwinding a deep production in
/// front of a long token must not rescan the token at each level.
pub struct Cursor<'s> {
    source: &'s str,
    lexer: Lexer<'s>,
    next: Option<Lookahead<'s>>,
    after: Option<Lookahead<'s>>,
    third: Option<Lookahead<'s>>,
}

impl<'s> Cursor<'s> {
    pub const fn new(source: &'s str, module: bool) -> Self {
        Self {
            source,
            lexer: Lexer::new(source, module),
            next: None,
            after: None,
            third: None,
        }
    }

    fn peek(&mut self) -> Result<Lookahead<'s>, Error> {
        if let Some(next) = self.next {
            return Ok(next);
        }
        let next = Lookahead::new(self.lexer)?;
        self.next = Some(next);
        Ok(next)
    }
}

#[derive(Clone, Copy)]
struct Lookahead<'s> {
    token: Token<'s>,
    lexer: Lexer<'s>,
}

impl<'s> Lookahead<'s> {
    fn new(mut lexer: Lexer<'s>) -> Result<Self, Error> {
        Ok(Self {
            token: lexer.scan(Goal::Div)?,
            lexer,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Next,
    Call(Rule),
    CallIn(Rule, Context),
    Done,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rule {
    Program,
    Block,
    Body,
    Statement,
    Item,
    Expression { min: u8, allow_in: bool },
    Object,
    Array,
    PropertyName,
    BindingPattern,
    Function(Form),
    Class(Form),
    Method(FunctionKind),
    Parameters,
    ModuleItem,
    MemberStart { allow_call: bool },
    MemberTail { start: Mark, allow_call: bool },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Form {
    Declaration,
    Expression,
    Default,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Context {
    pub strict: bool,
    pub module: bool,
    pub function: FunctionKind,
}

impl Context {
    pub const fn allows_await(self) -> bool {
        matches!(
            self.function,
            FunctionKind::Async | FunctionKind::AsyncGenerator | FunctionKind::AsyncArrow
        ) || (self.module && matches!(self.function, FunctionKind::None))
    }

    pub const fn allows_yield(self) -> bool {
        matches!(
            self.function,
            FunctionKind::Generator | FunctionKind::AsyncGenerator
        )
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FunctionKind {
    #[default]
    None,
    Normal,
    Generator,
    Async,
    AsyncGenerator,
    Arrow,
    AsyncArrow,
    StaticBlock,
    Field,
    Getter,
    Setter,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Mark {
    index: u32,
    start: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Syntax(usize),
    Grammar { offset: usize, cause: GrammarSyntax },
    Literal { offset: usize, cause: LiteralSyntax },
    Unsupported,
    Overflow,
    InvalidState,
}

impl From<jillclimb_lexer::Error> for Error {
    fn from(error: jillclimb_lexer::Error) -> Self {
        match error {
            jillclimb_lexer::Error::Syntax(offset) => Self::Syntax(offset),
            jillclimb_lexer::Error::Literal { offset, cause } => Self::Literal { offset, cause },
            jillclimb_lexer::Error::Unsupported(_) => Self::Unsupported,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(offset) => syntax(f, *offset, None),
            Self::Grammar { offset, cause } => syntax(f, *offset, Some(cause.message())),
            Self::Literal { offset, cause } => syntax(f, *offset, Some(cause.message())),
            Self::Unsupported => f.write_str("unsupported syntax"),
            Self::Overflow => f.write_str("syntax representation overflow"),
            Self::InvalidState => f.write_str("invalid parser state"),
        }
    }
}

impl core::error::Error for Error {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Grammar { cause, .. } => Some(cause),
            Self::Literal { cause, .. } => Some(cause),
            Self::Syntax(_) | Self::Unsupported | Self::Overflow | Self::InvalidState => None,
        }
    }
}

/// Syntax failure is distinct from terminal host, policy and implementation faults.
#[derive(Debug, Eq, PartialEq)]
pub enum ParseError<E> {
    Syntax(usize),
    Grammar { offset: usize, cause: GrammarSyntax },
    Literal { offset: usize, cause: LiteralSyntax },
    RegExp { offset: usize, cause: RegExpSyntax },
    Fault(Fault<E>),
}

impl ParseError<Infallible> {
    /// Forward a synchronous parse error when entering a phase that can also
    /// fail with a host payload.
    pub const fn widen<E>(self) -> ParseError<E> {
        match self {
            Self::Syntax(offset) => ParseError::Syntax(offset),
            Self::Grammar { offset, cause } => ParseError::Grammar { offset, cause },
            Self::Literal { offset, cause } => ParseError::Literal { offset, cause },
            Self::RegExp { offset, cause } => ParseError::RegExp { offset, cause },
            Self::Fault(fault) => ParseError::Fault(fault.widen()),
        }
    }
}

impl<E> From<Error> for ParseError<E> {
    fn from(error: Error) -> Self {
        match error {
            Error::Syntax(offset) => Self::Syntax(offset),
            Error::Grammar { offset, cause } => Self::Grammar { offset, cause },
            Error::Literal { offset, cause } => Self::Literal { offset, cause },
            Error::Unsupported => Self::Fault(Fault::Unsupported),
            Error::Overflow => Self::Fault(Fault::Overflow),
            Error::InvalidState => Self::Fault(Fault::InvalidState),
        }
    }
}

impl<E> From<Stop> for ParseError<E> {
    fn from(stop: Stop) -> Self {
        Self::Fault(stop.fault())
    }
}

impl<E> From<Fault<E>> for ParseError<E> {
    fn from(fault: Fault<E>) -> Self {
        Self::Fault(fault)
    }
}

impl<E: fmt::Display> fmt::Display for ParseError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(offset) => syntax(f, *offset, None),
            Self::Grammar { offset, cause } => syntax(f, *offset, Some(cause.message())),
            Self::Literal { offset, cause } => syntax(f, *offset, Some(cause.message())),
            Self::RegExp { offset, cause } => syntax(f, *offset, Some(cause.message())),
            Self::Fault(fault) => fault.fmt(f),
        }
    }
}

impl<E: core::error::Error + 'static> core::error::Error for ParseError<E> {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Syntax(_) => None,
            Self::Grammar { cause, .. } => Some(cause),
            Self::Literal { cause, .. } => Some(cause),
            Self::RegExp { cause, .. } => Some(cause),
            Self::Fault(fault) => Some(fault),
        }
    }
}

/// The original, source-independent cause of a syntax or early error.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum SyntaxCause {
    Grammar(GrammarSyntax),
    Literal(LiteralSyntax),
    RegExp(RegExpSyntax),
}

impl SyntaxCause {
    pub const fn message(self) -> &'static str {
        match self {
            Self::Grammar(cause) => cause.message(),
            Self::Literal(cause) => cause.message(),
            Self::RegExp(cause) => cause.message(),
        }
    }

    pub fn error(&self) -> &(dyn core::error::Error + 'static) {
        match self {
            Self::Grammar(error) => error,
            Self::Literal(error) => error,
            Self::RegExp(error) => error,
        }
    }
}

impl fmt::Debug for SyntaxCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.error(), f)
    }
}

impl fmt::Display for SyntaxCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.error(), f)
    }
}

impl core::error::Error for SyntaxCause {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        Some(self.error())
    }
}

/// A grammar error that can be reported without retaining any source text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GrammarSyntax {
    AsyncForOf,
    InvalidForTarget,
    ShorthandInitializer,
    InvalidPatternTarget,
    ArrayRestInitializer,
    ArrayRestComma,
    StrictEval { shorthand_initializer: bool },
    StrictArguments { shorthand_initializer: bool },
    EscapedKeyword { bytes: u32 },
}

impl GrammarSyntax {
    pub const fn message(self) -> &'static str {
        match self {
            Self::AsyncForOf => "for-of: parenthesize 'async' to use it as the loop target",
            Self::InvalidForTarget => "loop target must be assignable",
            Self::ShorthandInitializer => "shorthand defaults belong in destructuring patterns",
            Self::InvalidPatternTarget => "destructuring target must be assignable",
            Self::ArrayRestInitializer => "rest elements cannot have default values",
            Self::ArrayRestComma => "unexpected comma after rest element",
            Self::StrictEval {
                shorthand_initializer: false,
            } => "cannot assign to 'eval' in strict mode",
            Self::StrictEval {
                shorthand_initializer: true,
            } => "use a different target for 'eval' in strict mode",
            Self::StrictArguments {
                shorthand_initializer: false,
            } => "cannot assign to 'arguments' in strict mode",
            Self::StrictArguments {
                shorthand_initializer: true,
            } => "use a different target for 'arguments' in strict mode",
            Self::EscapedKeyword { .. } => "escape sequence in reserved word",
        }
    }
}

impl fmt::Display for GrammarSyntax {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl core::error::Error for GrammarSyntax {}

fn syntax(f: &mut fmt::Formatter<'_>, offset: usize, cause: Option<&str>) -> fmt::Result {
    f.write_str("syntax error at byte ")?;
    jillclimb_decimal::write_unsigned(f, offset)?;
    if let Some(reason) = cause {
        f.write_str(": ")?;
        f.write_str(reason)?;
    }
    Ok(())
}

/// Unconditionally reserved spellings per ECMA-262 §12.7.2. Grammar
/// lookahead supplies raw text. Identifier validation supplies decoded text.
pub fn reserved(raw: &str) -> bool {
    matches!(
        raw,
        "break"
            | "case"
            | "catch"
            | "class"
            | "const"
            | "continue"
            | "debugger"
            | "default"
            | "delete"
            | "do"
            | "else"
            | "enum"
            | "export"
            | "extends"
            | "false"
            | "finally"
            | "for"
            | "function"
            | "if"
            | "import"
            | "in"
            | "instanceof"
            | "new"
            | "null"
            | "return"
            | "super"
            | "switch"
            | "this"
            | "throw"
            | "true"
            | "try"
            | "typeof"
            | "var"
            | "void"
            | "while"
            | "with"
    )
}

pub fn span(token: Token<'_>) -> Result<Span, Error> {
    Ok(Span {
        start: offset(token.start)?,
        end: offset(token.end)?,
    })
}

fn offset(index: usize) -> Result<u32, Error> {
    u32::try_from(index).map_err(|_| Error::Overflow)
}
