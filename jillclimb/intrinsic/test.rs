//! Invariants required by realm creation and snapshots.
#![cfg(test)]
#![forbid(unsafe_code)]

use intrinsic::{BigIntMethod, Builtin, Intrinsic, NumberMethod, Role, WellKnownSymbol};

/// The original-object table can be populated without recursion or forward links.
#[test]
fn realm_indices() {
    for (i, &object) in Intrinsic::ALL.iter().enumerate() {
        assert_eq!(object.index(), i);
        if let Some(parent) = object.parent() {
            assert!(parent.index() < i);
        } else {
            assert_eq!(object, Intrinsic::ObjectPrototype);
        }
    }
    for (i, &symbol) in WellKnownSymbol::ALL.iter().enumerate() {
        assert_eq!(symbol.index(), i);
        assert_eq!(symbol.description(), format!("Symbol.{}", symbol.key()));
    }
}

/// No method replaces another. Only an accessor pair can share a property key.
#[test]
fn method_identity() {
    let mut constructors = Vec::new();
    let mut prototypes = Vec::new();
    for (i, &method) in Builtin::ALL.iter().enumerate() {
        let definition = method.definition();
        for &previous in &Builtin::ALL[..i] {
            let other = previous.definition();
            if other.owner == definition.owner && other.key == definition.key {
                assert_eq!(other.role, Role::Getter);
                assert_eq!(definition.role, Role::Setter);
            }
        }
        if let Role::Constructor {
            function,
            prototype,
        } = definition.role
        {
            assert!(method.is_constructor());
            assert!(!constructors.contains(&function));
            assert!(!prototypes.contains(&prototype));
            constructors.push(function);
            prototypes.push(prototype);
        } else {
            assert!(!method.is_constructor());
        }
    }
    for &constructor in &constructors {
        assert!(!prototypes.contains(&constructor));
    }
}

/// A snapshot cannot use an unknown token to select a dispatch entry.
#[test]
fn snapshot_tokens() {
    for &builtin in Builtin::ALL {
        assert_eq!(Builtin::from_id(builtin.id()), Some(builtin));
    }
    assert_eq!(Builtin::from_id(u32::MAX), None);
}

/// The optional radix counts toward the function length for Number only.
#[test]
fn radix_method_lengths() {
    assert_eq!(
        Builtin::BigInt(BigIntMethod::ToString).definition().length,
        0
    );
    assert_eq!(
        Builtin::Number(NumberMethod::ToString).definition().length,
        1
    );
}
