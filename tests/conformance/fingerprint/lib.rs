//! Host-only comparison of parse trees returned by the public syntax API.
#![forbid(unsafe_code)]

use std::hash::{DefaultHasher, Hash, Hasher};

use jillclimb_syntax::{Kind, Node};

/// A postorder sequence of node kinds, arities and semantic payloads
/// determines the ordered tree. A single-child grouping node is transparent.
/// Offsets, trivia and redundant delimiters have no role in the comparison.
/// This digest is for comparisons within one test run, not persistent identity.
pub fn normalized(source: &str, nodes: &[Node]) -> Option<u64> {
    let root = nodes.last()?;
    if !matches!(root.kind, Kind::Script | Kind::Module)
        || root.parent.is_some()
        || root.next.is_some()
        || root.subtree_start != 0
    {
        return None;
    }
    let mut digest = DefaultHasher::new();
    for (index, node) in nodes.iter().enumerate() {
        let arity = arity(nodes, index, node)?;
        let parent = node.parent.and_then(|id| nodes.get(id.index()));
        let first = parent
            .and_then(|node| node.first_child)
            .is_some_and(|id| id.index() == index);
        match node.kind {
            Kind::Group if arity != 1 => return None,
            Kind::Sequence if arity < 2 => return None,
            Kind::Group | Kind::Sequence => {}
            mut kind => {
                if first
                    && matches!(kind, Kind::String | Kind::Number)
                    && parent.is_some_and(|node| {
                        matches!(
                            node.kind,
                            Kind::Property
                                | Kind::PrototypeSetter
                                | Kind::Method
                                | Kind::Getter
                                | Kind::Setter
                                | Kind::Constructor
                                | Kind::Field
                                | Kind::AutoAccessor
                        )
                    })
                {
                    kind = Kind::PropertyName;
                }
                (kind, arity, node.strict).hash(&mut digest);
                atom(&mut digest, kind, node.token.text(source)?)?;
            }
        }
        // Expression , AssignmentExpression is left-associative. Expand
        // n-ary sequences at each completed operand after the first.
        if let Some(parent) = parent
            && parent.kind == Kind::Sequence
            && !first
        {
            (Kind::Sequence, 2_usize, parent.strict).hash(&mut digest);
        }
    }
    Some(digest.finish())
}

fn atom(digest: &mut DefaultHasher, kind: Kind, token: &str) -> Option<()> {
    match kind {
        Kind::Number => numeric(token)?.to_bits().hash(digest),
        Kind::String | Kind::PropertyName | Kind::ModuleName => name(digest, token)?,
        Kind::Identifier | Kind::BindingIdentifier | Kind::PrivateIdentifier => {
            identifier(digest, token);
        }
        // Retain operator tokens, RegExp patterns and flags, and the raw
        // spelling of template parts.
        _ => token.hash(digest),
    }
    Some(())
}

/// Require children to partition the subtree in order. In particular a
/// broken sibling link cannot make distinct trees appear to be equivalent.
fn arity(nodes: &[Node], index: usize, node: &Node) -> Option<usize> {
    let mut cursor = usize::try_from(node.subtree_start).ok()?;
    let mut next = node.first_child;
    let mut count = 0;
    while let Some(id) = next {
        if !(cursor..index).contains(&id.index()) {
            return None;
        }
        let child = nodes.get(id.index())?;
        if child.parent?.index() != index || usize::try_from(child.subtree_start).ok()? != cursor {
            return None;
        }
        cursor = id.index() + 1;
        count += 1;
        next = child.next;
    }
    (cursor == index).then_some(count)
}

fn numeric(token: &str) -> Option<f64> {
    let (radix, digits) = jillclimb_lexer::numeric_parts(token);
    jillclimb_number_parse::literal(digits.as_bytes(), radix, || Ok::<_, ()>(())).ok()?
}

/// Property keys may be spelled as identifiers, string literals or numbers.
/// Hash UTF-16 code units with a terminator outside their range, including
/// unpaired surrogates that cannot be represented by a Rust String.
fn name(digest: &mut DefaultHasher, token: &str) -> Option<()> {
    match token.as_bytes().first()? {
        b'\'' | b'"' => {
            let string = jillclimb_literal::scan(token).ok()?;
            for unit in string.cooked()? {
                digest.write_u32(u32::from(unit));
            }
        }
        b'0'..=b'9' | b'.' => {
            if token.ends_with('n') {
                // Preserve arbitrary precision and keep this spelling
                // distinct from a quoted property ending in 'n'.
                digest.write_u32(0x1_0001);
                token.hash(digest);
                return Some(());
            }
            let key = jillclimb_number::decimal(numeric(token)?).ok()?;
            for byte in key.as_bytes() {
                digest.write_u32(u32::from(*byte));
            }
        }
        _ => {
            identifier(digest, token);
            return Some(());
        }
    }
    digest.write_u32(0x1_0000);
    Some(())
}

fn identifier(digest: &mut DefaultHasher, token: &str) {
    for ch in jillclimb_lexer::identifier_chars(token) {
        for unit in ch.encode_utf16(&mut [0; 2]) {
            digest.write_u32(u32::from(*unit));
        }
    }
    digest.write_u32(0x1_0000);
}
