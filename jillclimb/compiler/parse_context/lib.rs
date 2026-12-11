//! Context-sensitive early errors on the resolved, postorder syntax tree.

#![no_std]

use core::convert::Infallible;

use jillclimb_lexer::identifier_chars;
use jillclimb_parse_core::{Context, Error, FunctionKind, GrammarSyntax, ParseError, reserved};
use jillclimb_policy::{Budget, Cancellation, Resource};
use jillclimb_syntax::{Id, Kind, Node};

/// The caller's lexical `this` environment for direct eval (§19.2.1.1).
/// Other scripts always start in the global context.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EvalScope {
    Global,
    Function,
    Method,
    DerivedConstructor,
    Initializer,
}

struct Checker<'a, H> {
    host: &'a H,
    budget: &'a mut Budget,
    source: &'a str,
    nodes: &'a [Node],
    module: bool,
    eval: EvalScope,
}

impl<H> Checker<'_, H>
where
    H: Cancellation,
{
    fn valid(&mut self, id: Id, node: &Node) -> Result<bool, ParseError<Infallible>> {
        let usage = match (node.kind, node.strict) {
            (Kind::Identifier | Kind::BindingIdentifier, _) => return self.identifier(id, node),
            (Kind::Unary, true) => {
                let op = node.token.text(self.source).ok_or(Error::InvalidState)?;
                if op == "delete" {
                    return self.deletable(id);
                }
                return Ok(true);
            }
            (Kind::Await | Kind::AwaitUsing | Kind::ForAwaitOf, _) => Usage::Await,
            (Kind::Yield | Kind::YieldStar, _) => Usage::Yield,
            (Kind::NewTarget, _) => Usage::NewTarget,
            (Kind::Super, _) => {
                let parent = self.node(node.parent)?;
                if parent.first_child != Some(id) {
                    return Ok(false);
                }
                if parent.kind == Kind::Member {
                    Usage::SuperProperty
                } else if parent.kind == Kind::Call {
                    Usage::SuperCall
                } else {
                    return Ok(false);
                }
            }
            _ => return Ok(true),
        };
        self.in_context(id, usage)
    }

    // ECMA-262 §13.1.1 applies to the StringValue, including Unicode escapes.
    // Property names are IdentifierNames and are deliberately absent here.
    fn identifier(&mut self, id: Id, node: &Node) -> Result<bool, ParseError<Infallible>> {
        let raw = node.token.text(self.source).ok_or(Error::InvalidState)?;
        self.budget
            .spend(self.host, Resource::ParseWork, raw.len())?;
        let mut buffer = [0; 10];
        let Some(name) = short_name(raw, &mut buffer) else {
            return Ok(true);
        };
        let usage = match name {
            "implements" | "interface" | "let" | "package" | "private" | "protected" | "public"
            | "static" => return Ok(!node.strict),
            "eval" | "arguments" if node.kind == Kind::BindingIdentifier => return Ok(!node.strict),
            "await" if self.module => return Ok(false),
            "yield" if node.strict => return Ok(false),
            "await" => Usage::AwaitName,
            "yield" => Usage::YieldName,
            "arguments" => {
                // ContainsArguments checks references, not labels.
                if matches!(
                    self.node(node.parent)?.kind,
                    Kind::Label | Kind::Break | Kind::Continue
                ) {
                    return Ok(true);
                }
                Usage::Arguments
            }
            _ if reserved(name) && raw != name => {
                let offset = usize::try_from(node.token.start).map_err(|_| Error::Overflow)?;
                let bytes = u32::try_from(raw.len()).map_err(|_| Error::Overflow)?;
                return Err(ParseError::Grammar {
                    offset,
                    cause: GrammarSyntax::EscapedKeyword { bytes },
                });
            }
            _ => return Ok(!reserved(name)),
        };
        self.in_context(id, usage)
    }

    fn in_context(&mut self, mut child: Id, usage: Usage) -> Result<bool, ParseError<Infallible>> {
        while let Some(id) = self.node(Some(child))?.parent {
            self.budget.spend(self.host, Resource::ParseWork, 1)?;
            if id <= child {
                return Err(Error::InvalidState.into());
            }
            let node = self.node(Some(id))?;
            let child_kind = self.node(Some(child))?.kind;
            let function = match (node.kind, child_kind) {
                (Kind::Parameters, _) if matches!(usage, Usage::Yield | Usage::Await) => {
                    return Ok(false);
                }
                // Declaration names inherit the surrounding grammar parameters.
                // Expression names use the same parameters as their function.
                (
                    Kind::FunctionDeclaration
                    | Kind::GeneratorDeclaration
                    | Kind::AsyncFunctionDeclaration
                    | Kind::AsyncGeneratorDeclaration,
                    Kind::BindingIdentifier,
                ) => None,
                // Arrows have no lexical bindings for super, new.target or arguments.
                (Kind::Arrow | Kind::AsyncArrow, _) if usage.lexical() => None,
                (Kind::Arrow | Kind::AsyncArrow, Kind::Parameters) => {
                    if node.kind == Kind::AsyncArrow && usage == Usage::AwaitName {
                        return Ok(false);
                    }
                    None
                }
                // A computed field name is evaluated outside the initializer.
                (Kind::Field, _) if node.first_child == Some(child) => None,
                (Kind::Script | Kind::Module, _) => Some(FunctionKind::None),
                (Kind::Field, _) => Some(FunctionKind::Field),
                (Kind::StaticBlock, _) => Some(FunctionKind::StaticBlock),
                (Kind::FunctionDeclaration | Kind::FunctionExpression, _) => {
                    Some(FunctionKind::Normal)
                }
                (Kind::GeneratorDeclaration | Kind::GeneratorExpression, _) => {
                    Some(FunctionKind::Generator)
                }
                (Kind::AsyncFunctionDeclaration | Kind::AsyncFunctionExpression, _) => {
                    Some(FunctionKind::Async)
                }
                (Kind::AsyncGeneratorDeclaration | Kind::AsyncGeneratorExpression, _) => {
                    Some(FunctionKind::AsyncGenerator)
                }
                (Kind::Arrow, _) => Some(FunctionKind::Arrow),
                (Kind::AsyncArrow, _) => Some(FunctionKind::AsyncArrow),
                (kind, _) if kind.is_function() => return Err(Error::InvalidState.into()),
                _ => None,
            };
            if let Some(function) = function {
                return Ok(self.allows(node, usage, function)?);
            }
            child = id;
        }
        Err(Error::InvalidState.into())
    }

    fn allows(&self, node: &Node, usage: Usage, function: FunctionKind) -> Result<bool, Error> {
        if node.kind == Kind::Script {
            match usage {
                Usage::Arguments => return Ok(self.eval != EvalScope::Initializer),
                Usage::NewTarget => return Ok(self.eval != EvalScope::Global),
                Usage::SuperCall => return Ok(self.eval == EvalScope::DerivedConstructor),
                Usage::SuperProperty => {
                    return Ok(matches!(
                        self.eval,
                        EvalScope::Method | EvalScope::DerivedConstructor | EvalScope::Initializer
                    ));
                }
                Usage::Await | Usage::Yield | Usage::AwaitName | Usage::YieldName => {}
            }
        }
        let context = Context {
            function,
            module: self.module,
            strict: node.strict,
        };
        Ok(match usage {
            Usage::Await => context.allows_await(),
            Usage::Yield => context.allows_yield(),
            Usage::AwaitName => !context.allows_await() && function != FunctionKind::StaticBlock,
            Usage::YieldName => !context.allows_yield(),
            Usage::Arguments => {
                !matches!(function, FunctionKind::Field | FunctionKind::StaticBlock)
            }
            Usage::NewTarget => function != FunctionKind::None,
            Usage::SuperCall | Usage::SuperProperty => self.allows_super(node, usage)?,
        })
    }

    fn allows_super(&self, node: &Node, usage: Usage) -> Result<bool, Error> {
        if matches!(node.kind, Kind::Field | Kind::StaticBlock) {
            return Ok(usage == Usage::SuperProperty);
        }
        if !node.kind.is_function() {
            return Ok(false);
        }
        let method = self.node(node.parent)?;
        if usage == Usage::SuperProperty {
            return Ok(matches!(
                method.kind,
                Kind::Method | Kind::Constructor | Kind::Getter | Kind::Setter
            ));
        }
        if method.kind != Kind::Constructor {
            return Ok(false);
        }
        // A direct super() requires a constructor with ClassHeritage.
        let body = self.node(method.parent)?;
        let class = self.node(body.parent)?;
        if body.kind != Kind::ClassBody
            || !matches!(class.kind, Kind::ClassDeclaration | Kind::ClassExpression)
        {
            return Err(Error::InvalidState);
        }
        let mut first = self.node(class.first_child)?;
        if first.kind == Kind::BindingIdentifier {
            first = self.node(first.next)?;
        }
        Ok(first.kind == Kind::Extends)
    }

    // ECMA-262 §13.5.1.1 looks through parentheses at the final reference.
    fn deletable(&mut self, mut parent: Id) -> Result<bool, ParseError<Infallible>> {
        while let Some(id) = self.node(Some(parent))?.first_child {
            self.budget.spend(self.host, Resource::ParseWork, 1)?;
            if id >= parent {
                return Err(Error::InvalidState.into());
            }
            let node = self.node(Some(id))?;
            if matches!(node.kind, Kind::Group | Kind::Chain) {
                parent = id;
            } else if matches!(node.kind, Kind::Member | Kind::OptionalMember) {
                let receiver = self.node(node.first_child)?;
                return Ok(self.node(receiver.next)?.kind != Kind::PrivateIdentifier);
            } else {
                return Ok(node.kind != Kind::Identifier);
            }
        }
        Err(Error::InvalidState.into())
    }

    fn node(&self, id: Option<Id>) -> Result<&Node, Error> {
        self.nodes
            .get(id.ok_or(Error::InvalidState)?.index())
            .ok_or(Error::InvalidState)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Usage {
    Await,
    Yield,
    AwaitName,
    YieldName,
    Arguments,
    NewTarget,
    SuperCall,
    SuperProperty,
}

impl Usage {
    const fn lexical(self) -> bool {
        matches!(
            self,
            Self::Arguments | Self::NewTarget | Self::SuperCall | Self::SuperProperty
        )
    }
}

/// Check the complete script or module after strictness propagation and
/// pattern resolution. Ancestor walks are charged per edge.
pub fn check<H>(
    host: &H,
    budget: &mut Budget,
    source: &str,
    nodes: &[Node],
    eval: EvalScope,
) -> Result<(), ParseError<Infallible>>
where
    H: Cancellation,
{
    let root = nodes.last().ok_or(Error::InvalidState)?;
    if !matches!(root.kind, Kind::Module | Kind::Script) {
        return Err(Error::InvalidState.into());
    }
    let mut checker = Checker {
        host,
        budget,
        source,
        nodes,
        module: root.kind == Kind::Module,
        eval,
    };
    for (index, node) in nodes.iter().enumerate() {
        checker.budget.spend(host, Resource::ParseWork, 1)?;
        let id = Id::new(index).ok_or(Error::Overflow)?;
        if !checker.valid(id, node)? {
            let offset = usize::try_from(node.token.start).map_err(|_| Error::Overflow)?;
            return Err(ParseError::Syntax(offset));
        }
    }
    Ok(())
}

// The longest restricted names are "instanceof" and "implements". Stop
// as soon as the lexically validated spelling cannot be a restricted name.
fn short_name<'a>(raw: &str, buffer: &'a mut [u8; 10]) -> Option<&'a str> {
    let mut len = 0;
    for ch in identifier_chars(raw) {
        if !ch.is_ascii_lowercase() {
            return None;
        }
        *buffer.get_mut(len)? = u8::try_from(ch).ok()?;
        len = len.checked_add(1)?;
    }
    core::str::from_utf8(buffer.get(..len)?).ok()
}
