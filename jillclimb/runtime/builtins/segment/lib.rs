//! [Unicode 17.0 boundaries](https://www.unicode.org/reports/tr29/tr29-47.html)
//! and CLDR locale tailoring.

#![no_std]

use jillclimb_utf16::CodePoint;

pub use jillclimb_segment_locale::Locale;

static TABLES: Tables = include!("tables.in");

/// Initial boundary rules shared by scans of different strings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Segmenter {
    state: State,
}

impl Segmenter {
    pub fn new(granularity: Granularity) -> Self {
        let state = match granularity {
            Granularity::Grapheme => State::Grapheme(Grapheme::default()),
            Granularity::Word => State::Word(Word::default()),
            Granularity::Sentence => State::Sentence(Sentence::default()),
        };
        Self { state }
    }

    /// Parse both stored slots before starting a localized boundary scan.
    pub fn from_slots(locale: &[u16], granularity: &[u16]) -> Option<Self> {
        let locale = Locale::lookup(locale)?;
        let mut profile = Self::new(Granularity::parse(granularity)?);
        match &mut profile.state {
            State::Grapheme(_) => {}
            State::Word(context) => context.japanese = locale == Locale::JAPANESE,
            State::Sentence(context) => context.greek = locale == Locale::GREEK,
        }
        Some(profile)
    }

    pub const fn scan(self, input: &[u16]) -> Segments<'_> {
        Segments {
            input,
            position: 0,
            state: self.state,
        }
    }
}

/// An allocation-free cursor whose boundary and lookbehind belong to one
/// immutable ECMAScript string.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Segments<'a> {
    input: &'a [u16],
    position: usize,
    state: State,
}

impl Segments<'_> {
    /// Advance a cursor to a saved UTF-16 index, rejecting offsets
    /// inside a segment. Charge the caller for every replayed boundary scan.
    pub fn at_boundary<E>(
        mut self,
        index: usize,
        mut tick: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<Self>, E> {
        tick()?;
        if index > self.input.len() {
            return Ok(None);
        }
        while self.position < index {
            if self.next_segment(&mut tick)?.is_none() {
                return Ok(None);
            }
        }
        Ok((self.position == index).then_some(self))
    }

    /// The UTF-16 code unit index of the next segment, or the length at end of input.
    pub const fn position(&self) -> usize {
        self.position
    }

    pub const fn granularity(&self) -> Granularity {
        match self.state {
            State::Grapheme(_) => Granularity::Grapheme,
            State::Word(_) => Granularity::Word,
            State::Sentence(_) => Granularity::Sentence,
        }
    }

    /// `tick` checks cancellation and debits
    /// work before each code point read, including lookahead. An error leaves
    /// this cursor unchanged. It does not undo charges made by the caller.
    pub fn next_segment<E>(
        &mut self,
        mut tick: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<Segment>, E> {
        let start = self.position;
        let mut cursor = Cursor {
            input: self.input,
            position: start,
        };
        let mut state = self.state;
        let mut word_like = false;
        while let Some((point, next)) = cursor.read(&mut tick)? {
            let first = cursor.position == start;
            match &mut state {
                State::Grapheme(context) => {
                    let current = property(TABLES.grapheme, point);
                    let conjunct = property(TABLES.conjunct, point);
                    let pictographic = property(TABLES.pictographic, point);
                    if !first && !context.joins(current, conjunct, pictographic) {
                        break;
                    }
                    context.advance(current, conjunct, pictographic);
                }
                State::Word(context) => {
                    let current = property(TABLES.word, point);
                    let class = context.class(point, current, first);
                    if !first && !context.joins(current, class, point, next, &mut tick)? {
                        break;
                    }
                    if current == Wb::Numeric
                        || (!current.ignored() && property(TABLES.alphabetic, point))
                    {
                        word_like = true;
                    }
                    context.advance(current, class);
                }
                State::Sentence(context) => {
                    let current = context.class(point);
                    if !first && !context.joins(current, next, &mut tick)? {
                        break;
                    }
                    context.advance(current);
                }
            }
            cursor = next;
        }
        let end = cursor.position;
        if end == start {
            return Ok(None);
        }
        self.position = end;
        self.state = state;
        Ok(Some(Segment {
            start,
            end,
            word_like: (self.granularity() == Granularity::Word).then_some(word_like),
        }))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Granularity {
    Grapheme,
    Word,
    Sentence,
}

impl Granularity {
    /// The case-sensitive option names accepted by `Intl.Segmenter`.
    pub fn parse(units: &[u16]) -> Option<Self> {
        if units == b"grapheme".map(u16::from) {
            Some(Self::Grapheme)
        } else if units == b"word".map(u16::from) {
            Some(Self::Word)
        } else if units == b"sentence".map(u16::from) {
            Some(Self::Sentence)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Segment {
    start: usize,
    end: usize,
    word_like: Option<bool>,
}

impl Segment {
    /// Inclusive UTF-16 code unit index.
    pub const fn start(self) -> usize {
        self.start
    }

    /// Exclusive UTF-16 code unit index.
    pub const fn end(self) -> usize {
        self.end
    }

    /// Word segments are word-like when they contain a numeric or non-ignored
    /// alphabetic character. Other granularities omit this attribute.
    pub const fn is_word_like(self) -> Option<bool> {
        self.word_like
    }
}

#[derive(Clone, Copy)]
struct Cursor<'a> {
    input: &'a [u16],
    position: usize,
}

impl Cursor<'_> {
    fn read<E>(self, tick: &mut impl FnMut() -> Result<(), E>) -> Result<Option<(u32, Self)>, E> {
        if self.position >= self.input.len() {
            return Ok(None);
        }
        tick()?;
        let Some(point) = CodePoint::at(self.input, self.position) else {
            return Ok(None);
        };
        // The decoded units are within the slice, so the sum is at most input.len().
        let position = self.position.saturating_add(point.width());
        Ok(Some((point.value(), Self { position, ..self })))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Grapheme(Grapheme),
    Word(Word),
    Sentence(Sentence),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Grapheme {
    previous: Gb,
    indic: Conjunct,
    pictographic: bool,
    odd_regional: bool,
}

impl Grapheme {
    fn joins(self, current: Gb, conjunct: Conjunct, pictographic: bool) -> bool {
        // GB3–GB5 take precedence over combining sequences.
        if self.previous == Gb::Cr && current == Gb::Lf {
            return true;
        }
        if self.previous.control() || current.control() {
            return false;
        }
        // GB6–GB9b
        matches!(
            (self.previous, current),
            (Gb::L, Gb::L | Gb::V | Gb::Lv | Gb::Lvt)
                | (Gb::Lv | Gb::V, Gb::V | Gb::T)
                | (Gb::Lvt | Gb::T, Gb::T)
                | (_, Gb::Extend | Gb::Zwj | Gb::SpacingMark)
                | (Gb::Prepend, _)
        ) || (self.indic == Conjunct::Linker && conjunct == Conjunct::Consonant)
            || (self.pictographic && self.previous == Gb::Zwj && pictographic)
            || (self.odd_regional && current == Gb::RegionalIndicator)
    }

    fn advance(&mut self, current: Gb, conjunct: Conjunct, pictographic: bool) {
        // GB9c requires a consonant followed by at least one linker.
        // An intervening extend retains the prefix already recognized.
        self.indic = match conjunct {
            Conjunct::Extend => self.indic,
            Conjunct::Linker if self.indic == Conjunct::Other => Conjunct::Other,
            Conjunct::Linker | Conjunct::Other | Conjunct::Consonant => conjunct,
        };
        // GB11 tracks a pictograph followed by Extend* and optionally a single ZWJ.
        self.pictographic = pictographic
            || (self.pictographic
                && self.previous != Gb::Zwj
                && matches!(current, Gb::Extend | Gb::Zwj));
        self.odd_regional = current == Gb::RegionalIndicator && !self.odd_regional;
        self.previous = current;
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Word {
    adjacent: Wb,
    previous: Wb,
    before_previous: Wb,
    odd_regional: bool,
    japanese: bool,
    previous_class: Option<Japanese>,
}

impl Word {
    fn class(self, point: u32, current: Wb, first: bool) -> Option<Japanese> {
        if !self.japanese {
            return None;
        }
        // WB4 preserves the preceding class through ignored characters.
        // At text start or after a newline, an Extend such as U+16FE4
        // can itself start an ideographic run.
        if !first && current.ignored() {
            return self.previous_class;
        }
        if property(TABLES.hiragana, point) {
            Some(Japanese::Hiragana)
        } else if matches!(point, 0x3005 | 0x3007 | 0x303b) || property(TABLES.ideographic, point) {
            Some(Japanese::Ideographic)
        } else {
            None
        }
    }

    fn joins<E>(
        self,
        current: Wb,
        class: Option<Japanese>,
        point: u32,
        mut next: Cursor<'_>,
        tick: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<bool, E> {
        // WB3–WB3d use actual neighbors. WB4 removes ignored characters
        // from the context of all subsequent rules.
        if self.adjacent == Wb::Cr && current == Wb::Lf {
            return Ok(true);
        }
        if self.adjacent.newline() || current.newline() {
            return Ok(false);
        }
        if current.ignored()
            || (self.adjacent == Wb::Zwj && property(TABLES.pictographic, point))
            || (self.adjacent == Wb::WSegSpace && current == Wb::WSegSpace)
        {
            return Ok(true);
        }

        let previous = self.previous;
        if (previous.alphanumeric() && current.alphanumeric())
            || (previous == Wb::HebrewLetter && current == Wb::SingleQuote)
            || (previous == Wb::Katakana && current == Wb::Katakana)
            || (previous.extensible() && current == Wb::ExtendNumLet)
            || (previous == Wb::ExtendNumLet && current.extensible())
            || (class.is_some() && class == self.previous_class)
            || (self.odd_regional && current == Wb::RegionalIndicator)
            || previous.connects(self.before_previous, current)
        {
            return Ok(true);
        }

        // WB6, WB7b and WB12 require one more significant character.
        // Each intervening run of ignored characters is scanned at most once here.
        if current.connects(previous, previous) {
            while let Some((point, rest)) = next.read(tick)? {
                let following = property(TABLES.word, point);
                if !following.ignored() {
                    return Ok(current.connects(previous, following));
                }
                next = rest;
            }
        }
        Ok(false)
    }

    fn advance(&mut self, current: Wb, class: Option<Japanese>) {
        self.adjacent = current;
        self.previous_class = class;
        if !current.ignored() {
            self.odd_regional = current == Wb::RegionalIndicator && !self.odd_regional;
            self.before_previous = self.previous;
            self.previous = current;
        }
    }
}

// CLDR common/segments/ja.xml WordBreak rules 13.3 and 13.4.
// Keep these classes alongside Word_Break because U+3005 is also ALetter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Japanese {
    Hiragana,
    Ideographic,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Sentence {
    greek: bool,
    previous: Sb,
    after_letter: bool,
    // Saved while the suffix matches SATerm Close* Sp*.
    terminator: Option<Sb>,
}

impl Sentence {
    // CLDR common/segments/el.xml adds both spellings of the Greek
    // question mark to STerm. SB8 lookahead uses the same class.
    fn class(self, point: u32) -> Sb {
        if self.greek && matches!(point, 0x003b | 0x037e) {
            Sb::STerm
        } else {
            property(TABLES.sentence, point)
        }
    }

    fn joins<E>(
        self,
        current: Sb,
        mut next: Cursor<'_>,
        tick: &mut impl FnMut() -> Result<(), E>,
    ) -> Result<bool, E> {
        // SB3–SB5
        if self.previous.paragraph() {
            return Ok(self.previous == Sb::Cr && current == Sb::Lf);
        }
        if current.ignored() {
            return Ok(true);
        }
        let Some(terminator) = self.terminator else {
            return Ok(true);
        };
        // SB6, SB7, SB8a–SB10
        if (self.previous == Sb::ATerm
            && (current == Sb::Numeric || (self.after_letter && current == Sb::Upper)))
            || matches!(current, Sb::SContinue | Sb::ATerm | Sb::STerm | Sb::Sp)
            || current.paragraph()
            || (current == Sb::Close && self.previous != Sb::Sp)
        {
            return Ok(true);
        }
        // SB8 only needs lookahead at a potential SB11 break. Consuming
        // the current character ends the suffix, so these scans never overlap.
        if terminator == Sb::ATerm {
            let mut following = current;
            while !matches!(
                following,
                Sb::OLetter | Sb::Upper | Sb::Lower | Sb::ATerm | Sb::STerm
            ) && !following.paragraph()
            {
                let Some((point, rest)) = next.read(tick)? else {
                    return Ok(false);
                };
                following = self.class(point);
                next = rest;
            }
            return Ok(following == Sb::Lower);
        }
        Ok(false)
    }

    fn advance(&mut self, current: Sb) {
        if current.ignored() && !self.previous.paragraph() {
            return;
        }
        if matches!(current, Sb::ATerm | Sb::STerm) {
            self.terminator = Some(current);
        } else if current != Sb::Sp && (current != Sb::Close || self.previous == Sb::Sp) {
            self.terminator = None;
        }
        self.after_letter = matches!(self.previous, Sb::Upper | Sb::Lower);
        self.previous = current;
    }
}

struct Tables {
    grapheme: &'static [(u32, Gb)],
    word: &'static [(u32, Wb)],
    sentence: &'static [(u32, Sb)],
    conjunct: &'static [(u32, Conjunct)],
    alphabetic: &'static [(u32, bool)],
    hiragana: &'static [(u32, bool)],
    ideographic: &'static [(u32, bool)],
    pictographic: &'static [(u32, bool)],
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Gb {
    #[default]
    Other,
    Cr,
    Lf,
    Control,
    Extend,
    L,
    V,
    T,
    Lv,
    Lvt,
    Prepend,
    RegionalIndicator,
    SpacingMark,
    Zwj,
}

impl Gb {
    const fn control(self) -> bool {
        matches!(self, Self::Control | Self::Cr | Self::Lf)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Conjunct {
    #[default]
    Other,
    Linker,
    Extend,
    Consonant,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Wb {
    #[default]
    Other,
    ALetter,
    HebrewLetter,
    DoubleQuote,
    SingleQuote,
    Extend,
    Format,
    Zwj,
    ExtendNumLet,
    Katakana,
    MidLetter,
    MidNum,
    MidNumLet,
    Cr,
    Lf,
    Newline,
    Numeric,
    RegionalIndicator,
    WSegSpace,
}

impl Wb {
    const fn ignored(self) -> bool {
        matches!(self, Self::Extend | Self::Format | Self::Zwj)
    }

    const fn newline(self) -> bool {
        matches!(self, Self::Newline | Self::Cr | Self::Lf)
    }

    const fn letter(self) -> bool {
        matches!(self, Self::ALetter | Self::HebrewLetter)
    }

    fn alphanumeric(self) -> bool {
        self.letter() || self == Self::Numeric
    }

    fn extensible(self) -> bool {
        self.alphanumeric() || matches!(self, Self::Katakana | Self::ExtendNumLet)
    }

    // WB6–WB7, WB7b–WB7c and WB11–WB12 suppress breaks on *both*
    // sides of the same bridge. A bridge requires matching classes.
    fn connects(self, left: Self, right: Self) -> bool {
        (matches!(self, Self::MidLetter | Self::MidNumLet | Self::SingleQuote)
            && left.letter()
            && right.letter())
            || (self == Self::DoubleQuote
                && left == Self::HebrewLetter
                && right == Self::HebrewLetter)
            || (matches!(self, Self::MidNum | Self::MidNumLet | Self::SingleQuote)
                && left == Self::Numeric
                && right == Self::Numeric)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Sb {
    #[default]
    Other,
    ATerm,
    STerm,
    SContinue,
    Cr,
    Lf,
    Sep,
    Sp,
    Close,
    Extend,
    Format,
    Lower,
    Upper,
    OLetter,
    Numeric,
}

impl Sb {
    const fn paragraph(self) -> bool {
        matches!(self, Self::Cr | Self::Lf | Self::Sep)
    }

    const fn ignored(self) -> bool {
        matches!(self, Self::Extend | Self::Format)
    }
}

// Runs are sorted by inclusive end and cover every code point through
// the last non-default run. The remaining tail takes the default value.
fn property<T>(runs: &[(u32, T)], point: u32) -> T
where
    T: Copy + Default,
{
    let index = runs.partition_point(|&(end, _)| end < point);
    if let Some(&(_, value)) = runs.get(index) {
        value
    } else {
        T::default()
    }
}
