//! Unicode case conversion for strings and ignore-case `RegExp` canonicalization.
#![forbid(unsafe_code)]
#![no_std]

use core::iter::once;

use jillclimb_utf16::CodePoint;

include!("tables.rs");

/// A UTF-16 case conversion with bounded work per step and no scratch storage.
///
/// Charge every step, including empty chunks produced by contextual lookahead
/// or deletion. Each step reads at most one code point and emits at most three
/// code units. Unpaired surrogates pass through unchanged.
pub struct CaseMapping<'a> {
    rest: &'a [u16],
    case: Case,
    language: Language,
    after_cased: bool,
    after_dot_base: bool,
    pending: Option<Pending<'a>>,
}

impl<'a> CaseMapping<'a> {
    pub const fn new(input: &'a [u16], case: Case, language: Language) -> Self {
        Self {
            rest: input,
            case,
            language,
            after_cased: false,
            after_dot_base: false,
            pending: None,
        }
    }

    // SpecialCasing.txt conditional mappings. Unicode section 3.13 defines
    // all contexts on the original input, including characters we remove.
    fn map(&mut self, point: u32, original: &'a [u16]) -> &'a [u16] {
        let table = match self.case {
            Case::Lower => LOWER,
            Case::Upper => UPPER,
        };
        let ordinary = lookup(table, point).unwrap_or(original);
        let (context, special): (_, &[u16]) = match (self.case, self.language, point) {
            (Case::Lower, _, 0x03a3) if self.after_cased => (Context::FinalSigma, &[0x03c2]),
            (Case::Lower, Language::Turkic, 0x0049) => (Context::NotBeforeDot, &[0x0131]),
            (Case::Lower, Language::Turkic, 0x0130) => return &[0x0069],
            (Case::Upper, Language::Turkic, 0x0069) => return &[0x0130],
            (Case::Lower, Language::Turkic, 0x0307)
            | (Case::Upper, Language::Lithuanian, 0x0307)
                if self.after_dot_base =>
            {
                return &[];
            }
            (Case::Lower, Language::Lithuanian, 0x0049) => (Context::MoreAbove, &[0x0069, 0x0307]),
            (Case::Lower, Language::Lithuanian, 0x004a) => (Context::MoreAbove, &[0x006a, 0x0307]),
            (Case::Lower, Language::Lithuanian, 0x012e) => (Context::MoreAbove, &[0x012f, 0x0307]),
            (Case::Lower, Language::Lithuanian, 0x00cc) => return &[0x0069, 0x0307, 0x0300],
            (Case::Lower, Language::Lithuanian, 0x00cd) => return &[0x0069, 0x0307, 0x0301],
            (Case::Lower, Language::Lithuanian, 0x0128) => return &[0x0069, 0x0307, 0x0303],
            _ => return ordinary,
        };
        self.pending = Some(Pending {
            rest: self.rest,
            context,
            ordinary,
            special,
        });
        &[]
    }

    fn advance(&mut self, point: u32) {
        // Ignorable takes precedence when a character is also cased.
        if self.case == Case::Lower && !contains(IGNORABLE, point) {
            self.after_cased = contains(CASED, point);
        }
        // Only combining classes other than 0 and 230 can intervene.
        if self.language != Language::Default && !contains(INTERVENING, point) {
            self.after_dot_base = match self.language {
                Language::Default => false,
                Language::Turkic => point == 0x0049,
                Language::Lithuanian => contains(SOFT_DOTTED, point),
            };
        }
    }
}

impl<'a> Iterator for CaseMapping<'a> {
    type Item = &'a [u16];

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(pending) = &mut self.pending {
            if let Some(output) = pending.step() {
                self.pending = None;
                return Some(output);
            }
            return Some(&[]);
        }
        let (point, original) = take(&mut self.rest)?;
        let output = self.map(point, original);
        self.advance(point);
        Some(output)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Case {
    Lower,
    Upper,
}

/// Tailorings in the Unicode Character Database. The caller resolves locales.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Language {
    Default,
    /// Turkish and Azerbaijani have identical casing rules.
    Turkic,
    Lithuanian,
}

/// The two ECMA-262 Canonicalize operations when ignore-case is enabled.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaseFolding {
    /// Uppercase a single UTF-16 unit without introducing ASCII.
    Legacy,
    /// Simple case folding of code points with either the u or the v flag.
    Unicode,
}

impl CaseFolding {
    pub fn canonicalize(self, point: u32) -> u32 {
        let table = match self {
            Self::Legacy => LEGACY,
            Self::Unicode => UNICODE,
        };
        lookup(table, point).unwrap_or(point)
    }

    /// All code points with the same canonical form, including the input.
    /// The generator verifies that there are at most four.
    pub fn equivalents(self, point: u32) -> impl Iterator<Item = u32> {
        let canonical = self.canonicalize(point);
        let inverse = match self {
            Self::Legacy => LEGACY_INVERSE,
            Self::Unicode => UNICODE_INVERSE,
        };
        let index = inverse.partition_point(|entry| entry.0 < canonical);
        let candidates = inverse.get(index..).unwrap_or_default();
        let others = candidates
            .iter()
            .take_while(move |entry| entry.0 == canonical)
            .map(|entry| entry.1);
        once(canonical).chain(others)
    }
}

struct Pending<'a> {
    rest: &'a [u16],
    context: Context,
    ordinary: &'a [u16],
    special: &'static [u16],
}

impl<'a> Pending<'a> {
    fn step(&mut self) -> Option<&'a [u16]> {
        let special = if let Some((point, _)) = take(&mut self.rest) {
            match self.context {
                Context::FinalSigma => {
                    if contains(IGNORABLE, point) {
                        return None;
                    }
                    !contains(CASED, point)
                }
                Context::NotBeforeDot | Context::MoreAbove if contains(INTERVENING, point) => {
                    return None;
                }
                Context::NotBeforeDot => point != 0x0307,
                Context::MoreAbove => contains(ABOVE, point),
            }
        } else {
            matches!(self.context, Context::FinalSigma | Context::NotBeforeDot)
        };
        Some(if special { self.special } else { self.ordinary })
    }
}

enum Context {
    FinalSigma,
    NotBeforeDot,
    MoreAbove,
}

fn take<'a>(rest: &mut &'a [u16]) -> Option<(u32, &'a [u16])> {
    let point = CodePoint::at(rest, 0)?;
    let (original, next) = rest.split_at_checked(point.width())?;
    *rest = next;
    Some((point.value(), original))
}

fn contains(ranges: &[(u32, u32)], point: u32) -> bool {
    let index = ranges.partition_point(|&(_, last)| last < point);
    ranges.get(index).is_some_and(|&(first, _)| first <= point)
}

fn lookup<T>(table: &[(u32, T)], point: u32) -> Option<T>
where
    T: Copy,
{
    let index = table.binary_search_by_key(&point, |entry| entry.0).ok()?;
    Some(table.get(index)?.1)
}
