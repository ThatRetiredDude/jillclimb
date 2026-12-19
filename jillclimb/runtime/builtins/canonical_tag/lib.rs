//! ECMA-402 locale canonicalization and LDML likely subtags.

#![no_std]

use core::pin::pin;

use core::cmp::Ordering;
use core::fmt;

use jillclimb_language_tag::{
    Immediate, Keyword, LanguageField, LanguageTag, RegionKey, Work, synchronous, type_with,
};

const EMPTY: Subtag = [0; 8];
const UND: Subtag = *b"und\0\0\0\0\0";
const HYPHEN: u16 = 0x2d;
const KEYS: [Keyword; 7] = [
    Keyword::Calendar,
    Keyword::Collation,
    Keyword::FirstDayOfWeek,
    Keyword::HourCycle,
    Keyword::CaseFirst,
    Keyword::Numeric,
    Keyword::NumberingSystem,
];

// Every alias maps one (language, script, region, variant set) to another.
// Separate the three classes of single-field lookup from compound matches.
// Unbounded guest variants are borrowed. Only the finite set mentioned in
// CLDR rules needs a mutable representation during substitution.
const SINGLE: &[Rule] = include_bytes!("single.bin")
    .as_chunks::<8>()
    .0
    .as_chunks::<8>()
    .0;
const COMPOUND: &[Rule] = include_bytes!("compound.bin")
    .as_chunks::<8>()
    .0
    .as_chunks::<8>()
    .0;
const VARIANTS: &[Subtag] = include_bytes!("variants.bin").as_chunks::<8>().0;
const CHOICES: &[[Subtag; 2]] = include_bytes!("choices.bin")
    .as_chunks::<8>()
    .0
    .as_chunks::<2>()
    .0;
const LIKELY: &[[[u8; 4]; 6]] = include_bytes!("likely.bin")
    .as_chunks::<4>()
    .0
    .as_chunks::<6>()
    .0;
const VALUES: &[[[u8; 24]; 3]] = include_bytes!("values.bin")
    .as_chunks::<24>()
    .0
    .as_chunks::<3>()
    .0;

/// The LDML operations used by `Intl.Locale` after canonicalization.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Likely {
    Maximize,
    Minimize,
}

impl Likely {
    /// Preserve the original canonical language ID when CLDR has no match.
    /// Without an output buffer, return the exact result length in UTF-16.
    pub fn apply<E>(
        self,
        tag: LanguageTag<'_>,
        output: Option<&mut [u16]>,
        step: impl FnMut() -> Result<(), E>,
    ) -> Result<usize, Error<E>> {
        synchronous(self.apply_with(tag, output, &mut Immediate(step)))
            .unwrap_or(Err(Error::Overflow))
    }

    pub async fn apply_with<E>(
        self,
        tag: LanguageTag<'_>,
        output: Option<&mut [u16]>,
        step: &mut impl Work<Error = E>,
    ) -> Result<usize, Error<E>> {
        pin!(Output::new(output, step).run(tag, Change::Likely(self))).await
    }

    fn replace(self, base: [Subtag; 3]) -> [Subtag; 3] {
        let Some(maximal) = maximize(base) else {
            return base;
        };
        if self == Self::Minimize {
            let [language, script, region] = maximal;
            // Remove Likely Subtags favors region over script.
            for trial in [
                [language, EMPTY, EMPTY],
                [language, EMPTY, region],
                [language, script, EMPTY],
            ] {
                if maximize(trial) == Some(maximal) {
                    return trial;
                }
            }
        }
        maximal
    }
}

/// ECMA-402 `RegionPreference` for a canonical locale. CLDR region table
/// keys are three ASCII digits or two uppercase letters padded with zero.
pub struct RegionPreference {
    region: [u8; 3],
    alternate: Option<[u8; 3]>,
}

impl RegionPreference {
    /// Prefer an explicit region, then a subdivision, then likely subtags.
    /// A separate regional override may have more specific service data.
    pub fn of<E>(
        tag: LanguageTag<'_>,
        step: impl FnMut() -> Result<(), E>,
    ) -> Result<Self, Error<E>> {
        let mut work = Immediate(step);
        let mut out = Output::new(None, &mut work);
        let region = if let Some(code) = tag.region() {
            part(code)?
        } else if let Some(code) = out.subdivision(tag, RegionKey::Subdivision)? {
            code
        } else {
            let mut id = synchronous(out.identity(tag)).unwrap_or(Err(Error::Overflow))?;
            out.likely(&mut id, Likely::Maximize)?;
            let [_, _, region] = id.base;
            region
        };
        let alternate = out.subdivision(tag, RegionKey::Override)?;
        let key = |[a, b, c, ..]: Subtag| [a.to_ascii_uppercase(), b.to_ascii_uppercase(), c];
        Ok(Self {
            region: if region == EMPTY {
                *b"001"
            } else {
                key(region)
            },
            alternate: alternate.map(key),
        })
    }

    /// A service tries the override first, then the locale's own region.
    pub fn regions(&self) -> impl Iterator<Item = [u8; 3]> {
        self.alternate
            .into_iter()
            .chain(core::iter::once(self.region))
    }
}

/// Validated options for `UpdateLanguageId` and `MakeLocaleRecord`.
/// Callers perform coercions and enforce option-specific enumerations.
#[derive(Default)]
pub struct Overrides<'a> {
    base: [Option<&'a [u16]>; 3],
    variants: Option<&'a [u16]>,
    keywords: [Option<&'a [u16]>; KEYS.len()],
}

impl<'a> Overrides<'a> {
    /// Retain a syntactically valid component. A rejected option leaves
    /// the previously supplied value unchanged.
    pub fn language<E>(
        &mut self,
        field: LanguageField,
        text: &'a [u16],
        step: impl FnMut() -> Result<(), E>,
    ) -> Result<bool, E> {
        synchronous(self.language_with(field, text, &mut Immediate(step))).unwrap_or(Ok(false))
    }

    pub async fn language_with<E>(
        &mut self,
        field: LanguageField,
        text: &'a [u16],
        step: &mut impl Work<Error = E>,
    ) -> Result<bool, E> {
        if !pin!(field.accepts_with(text, step)).await? {
            return Ok(false);
        }
        let [language, script, region] = &mut self.base;
        let slot = match field {
            LanguageField::Language => language,
            LanguageField::Script => script,
            LanguageField::Region => region,
            LanguageField::Variants => &mut self.variants,
        };
        *slot = Some(text);
        Ok(true)
    }

    /// Retain a well-formed type for a keyword supported by `Intl.Locale`.
    pub fn keyword<E>(
        &mut self,
        key: Keyword,
        text: &'a [u16],
        step: impl FnMut() -> Result<(), E>,
    ) -> Result<bool, E> {
        synchronous(self.keyword_with(key, text, &mut Immediate(step))).unwrap_or(Ok(false))
    }

    pub async fn keyword_with<E>(
        &mut self,
        key: Keyword,
        text: &'a [u16],
        step: &mut impl Work<Error = E>,
    ) -> Result<bool, E> {
        if !pin!(type_with(text, step)).await? {
            return Ok(false);
        }
        for (name, slot) in KEYS.into_iter().zip(&mut self.keywords) {
            if name == key {
                *slot = Some(text);
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Canonicalize before applying overrides and again on the result.
    /// This avoids retaining an intermediate copy of the canonical input.
    pub fn apply<E>(
        &self,
        tag: LanguageTag<'_>,
        output: Option<&mut [u16]>,
        step: impl FnMut() -> Result<(), E>,
    ) -> Result<usize, Error<E>> {
        synchronous(self.apply_with(tag, output, &mut Immediate(step)))
            .unwrap_or(Err(Error::Overflow))
    }

    pub async fn apply_with<E>(
        &self,
        tag: LanguageTag<'_>,
        output: Option<&mut [u16]>,
        step: &mut impl Work<Error = E>,
    ) -> Result<usize, Error<E>> {
        pin!(Output::new(output, step).run(tag, Change::Options(self))).await
    }

    fn next_keyword(&self, previous: Option<Group<'_>>) -> Option<Group<'a>> {
        for (name, &value) in KEYS.into_iter().zip(&self.keywords) {
            let [a, b] = name.name();
            let key = [a, b, 0, 0, 0, 0, 0, 0];
            if let Some(body) = value
                && previous.is_none_or(|prior| prior.key < key)
            {
                return Some(Group {
                    key,
                    body,
                    private: false,
                    position: 0,
                });
            }
        }
        None
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error<E> {
    Overflow,
    Capacity,
    Step(E),
}

impl<E> fmt::Display for Error<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Overflow => f.write_str("locale identifier representation overflow"),
            Self::Capacity => f.write_str("locale identifier buffer is too small"),
            Self::Step(_) => f.write_str("locale processing interrupted"),
        }
    }
}

impl<E: core::error::Error + 'static> core::error::Error for Error<E> {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Step(error) => Some(error),
            Self::Capacity | Self::Overflow => None,
        }
    }
}

type Subtag = [u8; 8];
type Rule = [Subtag; 8];

struct Output<'a, 's, F> {
    sink: Sink<'a>,
    len: usize,
    step: &'s mut F,
}

impl<'buf, 's, E, F> Output<'buf, 's, F>
where
    F: Work<Error = E>,
{
    fn new(output: Option<&'buf mut [u16]>, step: &'s mut F) -> Self {
        Self {
            sink: output.map_or(Sink::Count, Sink::Write),
            len: 0,
            step,
        }
    }

    async fn run(&mut self, tag: LanguageTag<'_>, change: Change<'_>) -> Result<usize, Error<E>> {
        self.step.step().await.map_err(Error::Step)?;
        pin!(self.language(tag, change)).await?;
        let options = match change {
            Change::Options(options) => Some(options),
            Change::None | Change::Transformed | Change::Likely(_) => None,
        };
        pin!(self.extensions(tag.extensions(), options)).await?;
        Ok(self.len)
    }

    fn tick(&mut self) -> Result<(), Error<E>> {
        self.step.tick().map_err(Error::Step)
    }

    fn byte(&mut self, byte: u8) -> Result<(), Error<E>> {
        let unit = u16::from(byte);
        match &mut self.sink {
            Sink::Count => {}
            Sink::Write(storage) => {
                *storage.get_mut(self.len).ok_or(Error::Capacity)? = unit;
            }
            Sink::Compare(remaining) => {
                *remaining = remaining.and_then(|text| text.strip_prefix(&[unit]));
            }
        }
        self.len = self.len.checked_add(1).ok_or(Error::Overflow)?;
        Ok(())
    }

    /// Append a short, zero-padded CLDR value or validated ASCII subtag.
    fn append(&mut self, bytes: &[u8]) -> Result<(), Error<E>> {
        self.tick()?;
        if self.len != 0 {
            self.byte(b'-')?;
        }
        for &byte in bytes {
            if byte == 0 {
                break;
            }
            self.byte(byte)?;
        }
        Ok(())
    }

    async fn plain(&mut self, text: &[u16]) -> Result<(), Error<E>> {
        for subtag in subtags(text) {
            self.step.step().await.map_err(Error::Step)?;
            self.append(&part(subtag)?)?;
        }
        Ok(())
    }

    fn aliases(&mut self, id: &mut Id) -> Result<(), Error<E>> {
        self.tick()?;
        while let Some(rule) = id.matching() {
            self.tick()?;
            id.replace(rule);
        }
        Ok(())
    }

    async fn known_variants(&mut self, text: &[u16]) -> Result<u64, Error<E>> {
        let mut mask = 0;
        for raw in subtags(text) {
            self.step.step().await.map_err(Error::Step)?;
            mask |= variant_mask(part(raw)?);
        }
        Ok(mask)
    }

    async fn identity(&mut self, tag: LanguageTag<'_>) -> Result<Id, Error<E>> {
        let language = part(tag.language())?;
        let mut id = Id {
            base: [
                if language == UND { EMPTY } else { language },
                part(tag.script().unwrap_or_default())?,
                part(tag.region().unwrap_or_default())?,
            ],
            variants: pin!(self.known_variants(tag.variants())).await?,
        };
        self.aliases(&mut id)?;
        Ok(id)
    }

    fn likely(&mut self, id: &mut Id, form: Likely) -> Result<(), Error<E>> {
        self.tick()?;
        id.base = form.replace(id.base);
        self.aliases(id)
    }

    fn subdivision(
        &mut self,
        tag: LanguageTag<'_>,
        key: RegionKey,
    ) -> Result<Option<Subtag>, Error<E>> {
        let Some(code) = tag
            .subdivision(key, || self.step.tick())
            .map_err(Error::Step)?
        else {
            return Ok(None);
        };
        // Canonicalize "und-" plus the region independently of the tag.
        let mut id = Id {
            base: [EMPTY, EMPTY, part(code)?],
            variants: 0,
        };
        self.aliases(&mut id)?;
        let [_, _, region] = id.base;
        Ok((region != EMPTY).then_some(region))
    }

    async fn language(&mut self, tag: LanguageTag<'_>, change: Change<'_>) -> Result<(), Error<E>> {
        let mut id = pin!(self.identity(tag)).await?;
        let mut variants = tag.variants();
        match change {
            Change::Likely(likely) => self.likely(&mut id, likely)?,
            Change::Options(options) => {
                for (current, new) in id.base.iter_mut().zip(options.base) {
                    if let Some(value) = new {
                        let value = part(value)?;
                        *current = if value == UND { EMPTY } else { value };
                    }
                }
                if let Some(replacement) = options.variants {
                    variants = replacement;
                    id.variants = pin!(self.known_variants(replacement)).await?;
                }
                self.aliases(&mut id)?;
            }
            Change::None | Change::Transformed => {}
        }
        let transformed = matches!(change, Change::Transformed);
        let [language, mut script, mut region] = id.base;
        self.append(if language == EMPTY { &UND } else { &language })?;
        if script != EMPTY {
            if !transformed {
                let [first, ..] = &mut script;
                first.make_ascii_uppercase();
            }
            self.append(&script)?;
        }
        if region != EMPTY {
            if !transformed {
                region.make_ascii_uppercase();
            }
            self.append(&region)?;
        }
        pin!(self.sorted_parts(variants, Some(id.variants))).await
    }

    /// Repeated minimum selection preserves a sorted set of arbitrarily
    /// many variants or attributes without a guest-sized temporary buffer.
    async fn sorted_parts(&mut self, text: &[u16], variants: Option<u64>) -> Result<(), Error<E>> {
        // Canonical inputs, including tags in snapshots, are already
        // in order. Stream them if alias replacement left the set intact.
        let mut previous = EMPTY;
        let mut present = 0;
        let mut sorted = true;
        for raw in subtags(text) {
            self.step.step().await.map_err(Error::Step)?;
            let current = part(raw)?;
            if current <= previous {
                sorted = false;
                break;
            }
            previous = current;
            present |= variant_mask(current);
        }
        if sorted && variants.is_none_or(|mask| mask == present) {
            return pin!(self.plain(text)).await;
        }
        let mut previous = EMPTY;
        loop {
            let mut next = None;
            let mut consider = |candidate: Subtag| {
                if candidate > previous && next.is_none_or(|min| candidate < min) {
                    next = Some(candidate);
                }
            };
            for raw in subtags(text) {
                self.step.step().await.map_err(Error::Step)?;
                let candidate = part(raw)?;
                if variants.is_none() || variant_mask(candidate) == 0 {
                    consider(candidate);
                }
            }
            if let Some(mut mask) = variants {
                while mask != 0 {
                    self.step.step().await.map_err(Error::Step)?;
                    let index =
                        usize::try_from(mask.trailing_zeros()).map_err(|_| Error::Overflow)?;
                    consider(*VARIANTS.get(index).ok_or(Error::Overflow)?);
                    mask &= mask.checked_sub(1).ok_or(Error::Overflow)?;
                }
            }
            let Some(word) = next else {
                return Ok(());
            };
            self.append(&word)?;
            previous = word;
        }
    }

    /// Split before the next key or singleton. All subtags were already
    /// validated and are at most eight units long.
    async fn prefix<'a>(
        &mut self,
        text: &'a [u16],
        boundary: impl Fn(&[u16]) -> bool,
    ) -> Result<(&'a [u16], &'a [u16]), Error<E>> {
        let mut rest = text;
        while let Some((word, tail)) = split(rest) {
            self.step.step().await.map_err(Error::Step)?;
            if boundary(word) {
                break;
            }
            rest = tail;
        }
        let end = text.len().checked_sub(rest.len()).ok_or(Error::Overflow)?;
        let prefix = text.get(..end).ok_or(Error::Overflow)?;
        Ok((prefix.strip_suffix(&[HYPHEN]).unwrap_or(prefix), rest))
    }

    async fn next<'a>(
        &mut self,
        text: &'a [u16],
        list: List,
        previous: Option<Group<'a>>,
        options: Option<&Overrides<'a>>,
    ) -> Result<Option<Group<'a>>, Error<E>> {
        // A supplied keyword wins a tie with the original field.
        let mut result = if list == List::Unicode {
            options.and_then(|options| options.next_keyword(previous))
        } else {
            None
        };
        let mut rest = text;
        while let Some((raw, tail)) = split(rest) {
            self.step.step().await.map_err(Error::Step)?;
            let key = part(raw)?;
            let private = list == List::Extensions && matches!(key, [b'x', ..]);
            let (body, next) = if private {
                // Private-use subtags may themselves look like extension keys.
                (tail, &[][..])
            } else {
                pin!(self.prefix(tail, |s| s.len() == raw.len())).await?
            };
            let group = Group {
                key,
                body,
                private,
                position: text.len().saturating_sub(rest.len()),
            };
            if pin!(self.before(list, previous, Some(group))).await?
                && pin!(self.before(list, Some(group), result)).await?
            {
                result = Some(group);
            }
            rest = next;
        }
        // Insert a missing Unicode extension in singleton order. Here a
        // tie must preserve the original attributes and unrelated fields.
        if list == List::Extensions
            && options.is_some_and(|o| o.keywords.iter().any(Option::is_some))
        {
            let group = Group {
                key: *b"u\0\0\0\0\0\0\0",
                body: &[],
                private: false,
                position: 0,
            };
            if pin!(self.before(list, previous, Some(group))).await?
                && pin!(self.before(list, Some(group), result)).await?
            {
                result = Some(group);
            }
        }
        Ok(result)
    }

    async fn before(
        &mut self,
        list: List,
        left: Option<Group<'_>>,
        right: Option<Group<'_>>,
    ) -> Result<bool, Error<E>> {
        let (Some(left), Some(right)) = (left, right) else {
            return Ok(true);
        };
        let order = (left.private, left.key).cmp(&(right.private, right.key));
        if list != List::Transformed || order != Ordering::Equal {
            return Ok(order == Ordering::Less);
        }
        // Equal tkeys retain all their values in canonical order. Including
        // position preserves even identical copies; ukeys retain only the first.
        let mut a = left.canonical_units();
        let mut b = right.canonical_units();
        loop {
            self.step.step().await.map_err(Error::Step)?;
            let first = a.next();
            let second = b.next();
            if first != second {
                return Ok(first < second);
            }
            if first.is_none() {
                return Ok(left.position < right.position);
            }
        }
    }

    async fn extensions(
        &mut self,
        text: &[u16],
        options: Option<&Overrides<'_>>,
    ) -> Result<(), Error<E>> {
        let mut previous = None;
        loop {
            let Some(group) = pin!(self.next(text, List::Extensions, previous, options)).await?
            else {
                break;
            };
            previous = Some(group);
            let key = group.key;
            self.append(&key)?;
            match key {
                [b'u', ..] => {
                    let (attributes, fields) =
                        pin!(self.prefix(group.body, |s| s.len() == 2)).await?;
                    pin!(self.sorted_parts(attributes, None)).await?;
                    pin!(self.fields(fields, List::Unicode, options)).await?;
                }
                [b't', ..] => {
                    let (language, fields) =
                        pin!(self.prefix(group.body, |s| matches!(s, [_, 0x30..=0x39]))).await?;
                    if !language.is_empty() {
                        let tag = pin!(LanguageTag::parse_with(language, self.step))
                            .await
                            .map_err(Error::Step)?
                            .ok_or(Error::Overflow)?;
                        pin!(self.language(tag, Change::Transformed)).await?;
                    }
                    pin!(self.fields(fields, List::Transformed, None)).await?;
                }
                _ => pin!(self.plain(group.body)).await?,
            }
        }
        Ok(())
    }

    async fn fields(
        &mut self,
        text: &[u16],
        list: List,
        options: Option<&Overrides<'_>>,
    ) -> Result<(), Error<E>> {
        // For duplicate ukeys, retain the first field. Duplicate tkeys
        // remain separate fields; tvalues cannot be empty.
        let mut previous = None;
        loop {
            let Some(group) = pin!(self.next(text, list, previous, options)).await? else {
                break;
            };
            previous = Some(group);
            let key = group.key;
            self.append(&key)?;
            if let Some(alias) = value_alias(key, group.body) {
                if list != List::Unicode || alias != b"true" {
                    self.append(alias)?;
                }
            } else if list != List::Unicode || !is_true(group.body) {
                pin!(self.plain(group.body)).await?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Change<'a> {
    None,
    Transformed,
    Likely(Likely),
    Options(&'a Overrides<'a>),
}

enum Sink<'a> {
    Count,
    Write(&'a mut [u16]),
    Compare(Option<&'a [u16]>),
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum List {
    Extensions,
    Unicode,
    Transformed,
}

#[derive(Clone, Copy)]
struct Group<'a> {
    key: Subtag,
    private: bool,
    position: usize,
    body: &'a [u16],
}

impl Group<'_> {
    fn canonical_units(&self) -> impl Iterator<Item = u16> {
        let alias = value_alias(self.key, self.body);
        let original = if alias.is_some() { &[] } else { self.body };
        // Validated input contains only letters, digits and hyphens.
        original
            .iter()
            .map(|&unit| unit | 0x20)
            .chain(alias.unwrap_or_default().iter().copied().map(u16::from))
    }
}

struct Id {
    base: [Subtag; 3],
    variants: u64,
}

impl Id {
    fn matching(&self) -> Option<&'static Rule> {
        let mut fallback = None;
        for rule in COMPOUND {
            let &[lang, script, region, variants, ..] = rule;
            let base = [lang, script, region];
            let mask = u64::from_le_bytes(variants);
            if self.variants & mask != mask
                || base
                    .into_iter()
                    .zip(self.base)
                    .any(|(old, current)| old != EMPTY && old != current)
            {
                continue;
            }
            if base == [EMPTY; 3] && mask.is_power_of_two() {
                // A lone variant sorts after every other single-field rule.
                fallback = Some(rule);
                break;
            }
            return Some(rule);
        }
        let [lang, script, region] = self.base;
        for key in [
            [lang, EMPTY, EMPTY],
            [EMPTY, script, EMPTY],
            [EMPTY, EMPTY, region],
        ] {
            if key == [EMPTY; 3] {
                continue;
            }
            if let Ok(index) = SINGLE
                .binary_search_by_key(&key, |&[language, script, region, ..]| {
                    [language, script, region]
                })
            {
                return SINGLE.get(index);
            }
        }
        fallback
    }

    fn replace(&mut self, rule: &Rule) {
        let &[
            lang,
            script,
            region,
            variants,
            new_lang,
            new_script,
            mut new_region,
            new_variants,
        ] = rule;
        let [language, writing_system, _] = self.base;
        if region != EMPTY
            && new_region != EMPTY
            && let Some([_, _, likely]) = maximize([language, writing_system, EMPTY])
            && CHOICES.binary_search(&[region, likely]).is_ok()
        {
            new_region = likely;
        }
        for ((current, old), new) in self
            .base
            .iter_mut()
            .zip([lang, script, region])
            .zip([new_lang, new_script, new_region])
        {
            if old != EMPTY || *current == EMPTY {
                *current = new;
            }
        }
        self.variants &= !u64::from_le_bytes(variants);
        self.variants |= u64::from_le_bytes(new_variants);
    }
}

/// Canonicalize a validated tag. Without an output buffer, return the exact
/// UTF-16 length. Discard the unpublished buffer on error. All input scans
/// and repeated ordering passes debit work and check cancellation via `step`.
pub fn canonicalize<E>(
    tag: LanguageTag<'_>,
    output: Option<&mut [u16]>,
    step: impl FnMut() -> Result<(), E>,
) -> Result<usize, Error<E>> {
    synchronous(canonicalize_with(tag, output, &mut Immediate(step)))
        .unwrap_or(Err(Error::Overflow))
}

pub async fn canonicalize_with<E>(
    tag: LanguageTag<'_>,
    output: Option<&mut [u16]>,
    step: &mut impl Work<Error = E>,
) -> Result<usize, Error<E>> {
    pin!(Output::new(output, step).run(tag, Change::None)).await
}

/// The zero-padded primary language after all compound and simple aliases.
/// Language matching does not require materializing the remaining subtags.
pub fn language<E>(
    tag: LanguageTag<'_>,
    step: impl FnMut() -> Result<(), E>,
) -> Result<[u8; 8], Error<E>> {
    synchronous(language_with(tag, &mut Immediate(step))).unwrap_or(Err(Error::Overflow))
}

pub async fn language_with<E>(
    tag: LanguageTag<'_>,
    step: &mut impl Work<Error = E>,
) -> Result<[u8; 8], Error<E>> {
    let mut output = Output::new(None, step);
    output.tick()?;
    let [language, _, _] = pin!(output.identity(tag)).await?.base;
    Ok(if language == EMPTY { UND } else { language })
}

/// Test a candidate `[[Locale]]` against the canonicalized stream of
/// its own parsed components, without allocating an output buffer.
pub fn is_canonical<E>(
    text: &[u16],
    mut step: impl FnMut() -> Result<(), E>,
) -> Result<bool, Error<E>> {
    let Some(tag) = LanguageTag::parse(text, &mut step).map_err(Error::Step)? else {
        return Ok(false);
    };
    let mut writer = Output {
        sink: Sink::Compare(Some(text)),
        len: 0,
        step: &mut Immediate(step),
    };
    synchronous(writer.run(tag, Change::None)).unwrap_or(Err(Error::Overflow))?;
    Ok(matches!(writer.sink, Sink::Compare(Some([]))))
}

/// Script identifier for `TextDirectionOfLocale`. Infer it only when
/// absent. Unrecognized languages need not have a likely script.
pub fn writing_system<E>(
    tag: LanguageTag<'_>,
    step: impl FnMut() -> Result<(), E>,
) -> Result<Option<[u8; 4]>, Error<E>> {
    let mut work = Immediate(step);
    let mut out = Output::new(None, &mut work);
    out.tick()?;
    let script = if let Some(script) = tag.script() {
        part(script)?
    } else {
        let id = synchronous(out.identity(tag)).unwrap_or(Err(Error::Overflow))?;
        let Some([_, script, _]) = maximize(id.base) else {
            return Ok(None);
        };
        script
    };
    let [a, b, c, d, ..] = script;
    Ok((script != EMPTY).then_some([a.to_ascii_uppercase(), b, c, d]))
}

fn maximize([lang, mut script, mut region]: [Subtag; 3]) -> Option<[Subtag; 3]> {
    if script == *b"zzzz\0\0\0\0" {
        script = EMPTY;
    }
    if region == *b"zz\0\0\0\0\0\0" {
        region = EMPTY;
    }
    let mut base = [lang, script, region];
    if !base.contains(&EMPTY) {
        return Some(base);
    }
    for key in [
        base,
        [lang, script, EMPTY],
        [lang, EMPTY, region],
        [lang, EMPTY, EMPTY],
    ] {
        let wide = |[a, b, c, d]: [u8; 4]| [a, b, c, d, 0, 0, 0, 0];
        let Ok(index) =
            LIKELY.binary_search_by_key(&key, |&[l, s, r, ..]| [wide(l), wide(s), wide(r)])
        else {
            continue;
        };
        let &[_, _, _, l, s, r] = LIKELY.get(index)?;
        for (current, replacement) in base.iter_mut().zip([l, s, r]) {
            if *current == EMPTY {
                *current = wide(replacement);
            }
        }
        return Some(base);
    }
    None
}

fn subtags(text: &[u16]) -> impl Iterator<Item = &[u16]> {
    text.split(|&unit| unit == HYPHEN)
        .filter(|word| !word.is_empty())
}

fn split(text: &[u16]) -> Option<(&[u16], &[u16])> {
    let first = subtags(text).next()?;
    let rest = text.get(first.len()..)?;
    Some((first, rest.strip_prefix(&[HYPHEN]).unwrap_or(rest)))
}

fn part<E>(text: &[u16]) -> Result<Subtag, Error<E>> {
    let mut part = EMPTY;
    let prefix = part.get_mut(..text.len()).ok_or(Error::Overflow)?;
    for (dst, &unit) in prefix.iter_mut().zip(text) {
        *dst = u8::try_from(unit)
            .map_err(|_| Error::Overflow)?
            .to_ascii_lowercase();
    }
    Ok(part)
}

fn variant_mask(part: Subtag) -> u64 {
    let Ok(index) = VARIANTS.binary_search(&part) else {
        return 0;
    };
    // The generator checks that every listed variant fits in the mask.
    1_u64.unbounded_shl(u32::try_from(index).unwrap_or(u32::MAX))
}

fn value_alias(key: Subtag, body: &[u16]) -> Option<&'static [u8]> {
    let mut lookup = [0; 24];
    let prefix = lookup.get_mut(..body.len())?;
    for (byte, &unit) in prefix.iter_mut().zip(body) {
        *byte = u8::try_from(unit).ok()?.to_ascii_lowercase();
    }
    let mut field = [0; 24];
    field.get_mut(..key.len())?.copy_from_slice(&key);
    let index = VALUES
        .binary_search_by_key(&[field, lookup], |&[name, old, _]| [name, old])
        .ok()?;
    let [_, _, alias] = VALUES.get(index)?;
    alias.split(|&byte| byte == 0).next()
}

fn is_true(text: &[u16]) -> bool {
    text.len() == 4
        && text
            .iter()
            .zip(b"true")
            .all(|(&unit, &expected)| unit | 0x20 == u16::from(expected))
}
