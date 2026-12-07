//! Case folding and single-character predicates for regular expressions.

#![no_std]
#![forbid(unsafe_code)]

use jillclimb_case_mapping::CaseFolding;
use jillclimb_character::{is_line_terminator, is_white_space};
use jillclimb_regexp::{Flags, Node, Pattern, Set};
use jillclimb_regexp_properties::Property;

/// A constant-size predicate evaluated once on a code unit or Unicode code point.
#[derive(Clone, Copy)]
pub struct Character {
    flags: Flags,
    test: Test,
    inverted: bool,
}

impl Character {
    /// Accept only atoms with one possible end position and no capture effects.
    /// Compound set expressions and string classes have their own matcher.
    pub fn atom(pattern: Pattern<'_>, node: Node) -> Option<Self> {
        if let Node::Literal(literal, flags) = node {
            return Some(Self {
                flags,
                test: Test::Literal(literal),
                inverted: false,
            });
        }
        if let Node::Dot(flags) = node {
            return Some(Self {
                flags,
                test: Test::Dot,
                inverted: false,
            });
        }
        if let Node::Class(root, flags) = node
            && !pattern.may_contain_strings(root)
        {
            let set = pattern.set(root)?;
            if let Set::Not(child) = set {
                let mut member = Self::member(pattern.set(child)?, flags)?;
                member.inverted = true;
                return Some(member);
            }
            return Self::member(set, flags);
        }
        None
    }

    /// Test membership of a single character. Properties of strings can also
    /// have single-character members.
    pub const fn member(set: Set, flags: Flags) -> Option<Self> {
        let test = match set {
            Set::Empty => Test::Empty,
            Set::Range(lo, hi) => Test::Range(lo, hi),
            Set::Digit => Test::Digit,
            Set::Space => Test::Space,
            Set::Word => Test::Word,
            Set::Property(property, negative) => Test::Property(property, negative),
            Set::Not(_)
            | Set::Union(..)
            | Set::Intersection(..)
            | Set::Difference(..)
            | Set::String(_) => return None,
        };
        Some(Self {
            flags,
            test,
            inverted: false,
        })
    }

    pub const fn flags(self) -> Flags {
        self.flags
    }

    pub fn matches(self, cp: u32) -> bool {
        let flags = self.flags;
        let member = match self.test {
            Test::Literal(literal) => canonicalize(flags, cp) == canonicalize(flags, literal),
            Test::Dot => flags.dot_all() || !line(cp),
            Test::Empty => false,
            Test::Digit => (0x30..=0x39).contains(&cp),
            Test::Word => word(cp, flags),
            Test::Space => {
                char::from_u32(cp).is_some_and(|c| is_white_space(c) || is_line_terminator(c))
            }
            Test::Range(lo, hi) => any_equivalent(flags, cp, |other| (lo..=hi).contains(&other)),
            Test::Property(property, negative) => {
                // In /iu, \P takes the complement before case folding.
                // In /iv both operands of subtraction are folded first.
                if negative && flags.unicode() {
                    any_equivalent(flags, cp, |other| !property.contains(other))
                } else {
                    any_equivalent(flags, cp, |other| property.contains(other)) != negative
                }
            }
        };
        // A bracketed complement negates membership after case folding,
        // even when its operand is itself a negative property escape.
        member != self.inverted
    }
}

#[derive(Clone, Copy)]
enum Test {
    Literal(u32),
    Dot,
    Empty,
    Range(u32, u32),
    Digit,
    Space,
    Word,
    Property(Property, bool),
}

pub fn line(cp: u32) -> bool {
    char::from_u32(cp).is_some_and(is_line_terminator)
}

pub fn word(cp: u32, flags: Flags) -> bool {
    matches!(canonicalize(flags, cp), 0x30..=0x39 | 0x41..=0x5a | 0x5f | 0x61..=0x7a)
}

const fn folding(flags: Flags) -> Option<CaseFolding> {
    if !flags.ignore_case() {
        None
    } else if flags.full_unicode() {
        Some(CaseFolding::Unicode)
    } else {
        Some(CaseFolding::Legacy)
    }
}

pub fn canonicalize(flags: Flags, cp: u32) -> u32 {
    if let Some(fold) = folding(flags) {
        fold.canonicalize(cp)
    } else {
        cp
    }
}

fn any_equivalent(flags: Flags, cp: u32, mut predicate: impl FnMut(u32) -> bool) -> bool {
    if let Some(fold) = folding(flags) {
        fold.equivalents(cp).any(predicate)
    } else {
        predicate(cp)
    }
}
