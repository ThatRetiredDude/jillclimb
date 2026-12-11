//! Flat ECMAScript syntax in postorder. The root is the last node.

#![no_std]

use core::error::Error;
use core::future::Future;
use core::num::NonZeroU32;

/// Storage for postorder syntax nodes. Both views must expose the same
/// initialized, exclusively owned slots. Drop must release the storage.
pub trait NodeHost: Sync {
    type Error: Error + Send + 'static;
    type ParseNodes: AsRef<[Node]> + AsMut<[Node]> + Send;

    fn parse_nodes(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::ParseNodes, Self::Error>> + Send;
}

/// Child and sibling links follow source order. Token spans locate operators or
/// literal spellings, even when the enclosing node covers an entire expression.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Node {
    pub kind: Kind,
    pub span: Span,
    pub token: Span,
    pub parent: Option<Id>,
    pub first_child: Option<Id>,
    pub next: Option<Id>,
    pub strict: bool,
    pub legacy: Legacy,
    pub trailing_comma: bool,
    /// Index of the first node in this contiguous subtree.
    pub subtree_start: u32,
    /// Temporary name table entry for static semantics. Cleared before lowering.
    pub scratch: Option<Id>,
}

/// Strict token restrictions and function declaration semantics.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Legacy {
    #[default]
    None,
    StrictError,
    /// An additional global var, subject to runtime checks. Also marks
    /// the Script containing it for early global property creation.
    GlobalVar,
    /// The script already declares this name. Only the later assignment remains.
    ExistingVar,
    BodyVar,
    /// Use the lexical binding already created for an earlier block function.
    RepeatedFunction,
    /// The block also has a legacy var. Assign it on each declaration
    /// that actually runs, including in separate switch clauses.
    RepeatedVar,
    /// A later var-scoped function replaces this one, even in strict code.
    Overridden,
}

impl Legacy {
    pub const fn repeated(self) -> bool {
        matches!(self, Self::RepeatedFunction | Self::RepeatedVar)
    }
}

/// One-based internally to keep optional syntax links four bytes wide.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Id(NonZeroU32);

impl Id {
    pub fn new(index: usize) -> Option<Self> {
        let value = u32::try_from(index).ok()?.checked_add(1)?;
        Some(Self(NonZeroU32::new(value)?))
    }

    pub fn index(self) -> usize {
        usize::try_from(self.0.get().saturating_sub(1)).unwrap_or(usize::MAX)
    }
}

/// Half-open source byte offsets.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn text(self, source: &str) -> Option<&str> {
        let start = usize::try_from(self.start).ok()?;
        let end = usize::try_from(self.end).ok()?;
        source.get(start..end)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum Kind {
    #[default]
    Empty,
    Script,
    Module,
    ExpressionStatement,
    Block,
    Number,
    String,
    Boolean,
    Null,
    Identifier,
    BindingIdentifier,
    Unary,
    Binary,
    Group,
    Var,
    Let,
    Const,
    Using,
    AwaitUsing,
    Binding,
    If,
    While,
    With,
    DoWhile,
    For,
    ForIn,
    ForOf,
    ForAwaitOf,
    Switch,
    Case,
    Default,
    Try,
    Catch,
    Label,
    Break,
    Continue,
    Return,
    Throw,
    Debugger,
    PrefixUpdate,
    PostfixUpdate,
    Assignment,
    Sequence,
    Conditional,
    Yield,
    YieldStar,
    Await,
    This,
    Super,
    BigInt,
    PrivateIdentifier,
    RegExp,
    Member,
    OptionalMember,
    Call,
    OptionalCall,
    New,
    NewTarget,
    ImportMeta,
    ImportCall,
    Spread,
    Template,
    TemplatePart,
    TaggedTemplate,
    Arrow,
    AsyncArrow,
    Parameters,
    FunctionDeclaration,
    FunctionExpression,
    GeneratorDeclaration,
    GeneratorExpression,
    AsyncFunctionDeclaration,
    AsyncFunctionExpression,
    AsyncGeneratorDeclaration,
    AsyncGeneratorExpression,
    Array,
    Object,
    ArrayPattern,
    ObjectPattern,
    ArrayBinding,
    ObjectBinding,
    Hole,
    Rest,
    DefaultValue,
    Property,
    /// A literal, non-computed `__proto__: value` property.
    PrototypeSetter,
    Shorthand,
    PropertyName,
    ComputedName,
    Method,
    Getter,
    Setter,
    ClassDeclaration,
    ClassExpression,
    Extends,
    ClassBody,
    Constructor,
    Field,
    Static,
    StaticBlock,
    Chain,
    Import,
    NamespaceImport,
    NamedImport,
    ImportAttribute,
    ModuleName,
    Export,
    NamedExport,
    StarExport,
    ExportDeclaration,
    ExportDefault,
    SourceImport,
    DeferredImport,
    SourceImportCall,
    DeferredImportCall,
}

impl Kind {
    /// Function nodes introduce parameter and body contexts. Method nodes
    /// enclose a property name and a separate function expression.
    pub const fn is_function(self) -> bool {
        matches!(
            self,
            Self::FunctionDeclaration
                | Self::FunctionExpression
                | Self::GeneratorDeclaration
                | Self::GeneratorExpression
                | Self::AsyncFunctionDeclaration
                | Self::AsyncFunctionExpression
                | Self::AsyncGeneratorDeclaration
                | Self::AsyncGeneratorExpression
                | Self::Arrow
                | Self::AsyncArrow
        )
    }
}
