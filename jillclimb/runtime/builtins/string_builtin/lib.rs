//! Native String built-ins over inline primitive spellings and immutable strings.

#![no_std]

use core::convert::Infallible;
use core::ops::Range;
use core::pin::pin;

use jillclimb_binary::{to_integer_saturating, to_uint16};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::{Text as Spelling, to_number, to_number_in};
use jillclimb_heap::{Generate, Heap, HeapHost, ObjectKind, StringStep, Strings, UnitWriter};
use jillclimb_intrinsic::{Intrinsic, StringMethod};
use jillclimb_length::{Length, array_length};
use jillclimb_number_parse::StringNumber;
use jillclimb_policy::{Budget, Cancellation, Fault, Host, Resource, Stop};
use jillclimb_strings::{Search, Text, Trim};
use jillclimb_to_object::get_prototype_from_constructor;
use jillclimb_utf16::CodePoint;
use jillclimb_value::{ObjectId, StringId, SymbolId, Value};

const TYPE: Action = Action::Error(ErrorKind::Type);
const RANGE: Action = Action::Error(ErrorKind::Range);

/// The immutable result of converting a String constructor argument.
/// An inline spelling stays with the guest frame during prototype lookup.
#[derive(Clone, Copy, Debug)]
pub struct Wrapper(Option<Spelling>);

impl Wrapper {
    /// An omitted argument means the empty string. A Symbol requests a
    /// guest `TypeError` before the constructor reads any prototype.
    pub fn new<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        value: Option<Value>,
    ) -> Result<Option<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge(host, Resource::Fuel, 1)?;
        let Some(value) = value else {
            return Ok(Some(Self(None)));
        };
        heap.check_value(value)?;
        let Some(text) = Spelling::new(value)? else {
            return Ok(None);
        };
        Ok(Some(Self(Some(text))))
    }

    /// Publish the payload and its wrapper in one transaction.
    pub async fn create<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        prototype: ObjectId,
    ) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        heap.kind(prototype)?;
        let (slots, units) = if let Some(text) = &self.0 {
            if let Some(inline) = text.inline() {
                (2, inline.len())
            } else {
                text.units(heap.strings()?)?;
                (1, 0)
            }
        } else {
            (2, 0)
        };
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        let string = if let Some(text) = self.0 {
            text.intern(host, budget, &mut batch)?
        } else {
            batch.intern(host, budget, &[])?
        };
        let object =
            batch.create_object(host, budget, ObjectKind::String(string), Some(prototype))?;
        budget.check(host)?;
        batch.commit();
        Ok(BuiltinStep::Return(Value::Object(object)))
    }
}

struct Scan<'a, H> {
    host: &'a H,
    budget: &'a mut Budget,
}

impl<H: Host> jillclimb_strings::Work<Fault<H::Error>> for Scan<'_, H> {
    async fn step(&mut self) -> Result<(), Fault<H::Error>> {
        self.budget.charge_fuel(self.host, 1).await
    }
}

struct Context<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
}

impl<H: HeapHost> Context<'_, H> {
    fn start(&mut self, method: StringMethod, call: Call<'_>) -> Result<Input, Fault<H::Error>> {
        if method == StringMethod::Constructor {
            let value = call.args.first().copied();
            if let Some(target) = call.new_target {
                let Some(source) = Wrapper::new(self.host, self.budget, self.heap, value)? else {
                    return Ok(Input::Ready(TYPE));
                };
                let prototype = get_prototype_from_constructor(
                    self.host,
                    self.budget,
                    self.heap,
                    target,
                    Intrinsic::StringPrototype,
                )?;
                return Ok(Input::Ready(Action::Wrap { source, prototype }));
            }
            let Some(value) = value else {
                return Ok(Input::Ready(Action::make(0, Contents::Empty)));
            };
            if let Value::Symbol(id) = value {
                return Ok(Input::Symbol(id));
            }
            return Ok(Input::Convert(value));
        }
        if call.new_target.is_some() {
            return Ok(Input::Ready(TYPE));
        }
        if matches!(method, StringMethod::ValueOf | StringMethod::ToString) {
            return self.string_value(call.receiver).map(Input::Ready);
        }
        if method == StringMethod::FromCharCode {
            return Ok(Input::Codes(Codes::Units));
        }
        if method == StringMethod::FromCodePoint {
            return Ok(Input::Codes(Codes::Points));
        }
        if method == StringMethod::Next {
            return self.next(call.receiver).map(Input::Ready);
        }
        if matches!(call.receiver, Value::Null | Value::Undefined) {
            return Ok(Input::Ready(TYPE));
        }
        if method == StringMethod::Concat {
            return self.concat(call.receiver, call.args).map(Input::Ready);
        }
        if matches!(
            method,
            StringMethod::Match | StringMethod::MatchAll | StringMethod::Search
        ) && matches!(call.arg(0), Value::Object(_))
        {
            // TODO(anp) resume the symbol hook before converting the receiver.
            return Err(Fault::Unsupported);
        }
        Ok(Input::Convert(call.receiver))
    }

    fn string_value(&self, receiver: Value) -> Result<Action, Fault<H::Error>> {
        let id = if let Value::String(id) = receiver {
            id
        } else if let Value::Object(object) = receiver
            && let ObjectKind::String(id) = self.heap.kind(object)?
        {
            id
        } else {
            return Ok(TYPE);
        };
        self.heap.string(id)?;
        Ok(Action::Return(Value::String(id)))
    }

    fn next(&mut self, receiver: Value) -> Result<Action, Fault<H::Error>> {
        let Value::Object(iterator) = receiver else {
            return Ok(TYPE);
        };
        let Some(step) = self.heap.string_step(iterator)? else {
            return Ok(TYPE);
        };
        Ok(Action::Build(Product::Next(step)))
    }

    async fn codes(&mut self, args: &[Value], codes: Codes) -> Result<Action, Fault<H::Error>> {
        let mut numbers = CodeNumbers::new(self.host, self.budget, self.heap)?;
        let mut length = 0_usize;
        for &arg in args {
            numbers.visit().await?;
            // Both passes below must be free of observable conversions.
            if matches!(arg, Value::Object(_)) {
                return Err(Fault::Unsupported);
            }
            let Some(number) = pin!(numbers.convert(arg)).await? else {
                return Ok(TYPE);
            };
            let Some(point) = codes.point(number) else {
                return Ok(RANGE);
            };
            length = length.checked_add(point.width()).ok_or(Fault::Overflow)?;
        }
        Ok(Action::generate(length, Source::Codes(codes)))
    }

    fn concat(&mut self, source: Value, args: &[Value]) -> Result<Action, Fault<H::Error>> {
        let Some(first) = Spelling::new(source)? else {
            return Ok(TYPE);
        };
        let size = first.units(self.heap.strings()?)?.len();
        let mut length = size;
        for &arg in args {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            let Some(part) = Spelling::new(arg)? else {
                return Ok(TYPE);
            };
            length = length
                .checked_add(part.units(self.heap.strings()?)?.len())
                .ok_or(Fault::Overflow)?;
        }
        if size == length && matches!(source, Value::String(_)) {
            return Ok(Action::Return(source));
        }
        Ok(Action::make(length, Contents::Concat(source)))
    }

    fn element(
        &mut self,
        source: Spelling,
        arg: Value,
        element: Element,
    ) -> Result<Action, Fault<H::Error>> {
        let Some(index) = to_number(self.host, self.budget, self.heap, arg)? else {
            return Ok(TYPE);
        };
        let index = to_integer_saturating(index);
        let text = Text::new(source.units(self.heap.strings()?)?);
        let unit = match element {
            Element::At => text.at(index),
            Element::Char => text.char_at(index),
            Element::Code => {
                let number = text.char_at(index).map_or(f64::NAN, f64::from);
                return Ok(Action::Return(Value::Number(number)));
            }
            Element::Point => {
                let Some(point) = text.code_point_at(index) else {
                    return Ok(Action::Return(Value::Undefined));
                };
                return Ok(Action::Return(Value::Number(f64::from(point))));
            }
        };
        if let Some(unit) = unit {
            let id = self.heap.intern(self.host, self.budget, &[unit])?;
            return Ok(Action::Return(Value::String(id)));
        }
        if matches!(element, Element::Char) {
            return self.part(source, 0..0);
        }
        Ok(Action::Return(Value::Undefined))
    }

    fn search(
        &mut self,
        source: Spelling,
        args: Pair,
        mode: Search,
        boolean: bool,
    ) -> Result<Action, Fault<H::Error>> {
        let value = args.first;
        if boolean && matches!(value, Value::Object(_)) {
            // TODO(anp) suspend for IsRegExp before converting the search argument.
            return Err(Fault::Unsupported);
        }
        self.budget.charge(self.host, Resource::Fuel, 1)?;
        let Some(needle) = Spelling::new(value)? else {
            return Ok(TYPE);
        };
        let arg = args.second.unwrap_or(Value::Undefined);
        let Some(number) = to_number(self.host, self.budget, self.heap, arg)? else {
            return Ok(TYPE);
        };
        let position = if (mode == Search::EndsWith && args.second.is_none())
            || (mode == Search::LastIndexOf && number.is_nan())
        {
            i64::MAX
        } else {
            to_integer_saturating(number)
        };
        Ok(Action::Search {
            source,
            needle,
            mode,
            position,
            boolean,
        })
    }

    fn slice(
        &mut self,
        source: Spelling,
        args: Pair,
        mode: Slice,
    ) -> Result<Action, Fault<H::Error>> {
        let Some(start) = to_number(self.host, self.budget, self.heap, args.first)? else {
            return Ok(TYPE);
        };
        let start = to_integer_saturating(start);
        let end = if let Some(arg) = args.second {
            let Some(end) = to_number(self.host, self.budget, self.heap, arg)? else {
                return Ok(TYPE);
            };
            to_integer_saturating(end)
        } else {
            i64::MAX
        };
        let text = Text::new(source.units(self.heap.strings()?)?);
        let range = match mode {
            Slice::Relative => text.slice(start, end),
            Slice::Absolute => text.substring(start, end),
            Slice::Length => text.substr(start, end),
        };
        self.part(source, range)
    }

    async fn trim(&mut self, source: Spelling, mode: Trim) -> Result<Action, Fault<H::Error>> {
        let text = Text::new(source.units(self.heap.strings()?)?);
        let range = text
            .trim(
                mode,
                Scan {
                    host: self.host,
                    budget: self.budget,
                },
            )
            .await?;
        self.part(source, range)
    }

    fn part(&self, source: Spelling, range: Range<usize>) -> Result<Action, Fault<H::Error>> {
        if range.start == 0 && range.end == source.units(self.heap.strings()?)?.len() {
            return Ok(Action::Build(Product::Spelling(source)));
        }
        if source.inline().is_none() {
            return Ok(Action::Build(Product::Slice(source, range)));
        }
        Ok(Action::make(range.len(), Contents::Part(source, range)))
    }

    fn repeat(&mut self, source: Spelling, arg: Value) -> Result<Action, Fault<H::Error>> {
        let Some(number) = to_number(self.host, self.budget, self.heap, arg)? else {
            return Ok(TYPE);
        };
        let count = to_integer_saturating(number);
        if count < 0 || number.is_infinite() {
            return Ok(RANGE);
        }
        let size = source.units(self.heap.strings()?)?.len();
        if count == 1 || size == 0 {
            return Ok(Action::Build(Product::Spelling(source)));
        }
        let count = usize::try_from(count).map_err(|_| Fault::Overflow)?;
        let Some(length) = count.checked_mul(size) else {
            return Ok(RANGE);
        };
        Ok(Action::make(length, Contents::Repeat(source)))
    }

    fn pad(
        &mut self,
        source: Spelling,
        args: Pair,
        start: bool,
    ) -> Result<Action, Fault<H::Error>> {
        let Some(number) = to_number(self.host, self.budget, self.heap, args.first)? else {
            return Ok(TYPE);
        };
        let length = Length::from_number(number).get();
        if length <= source.units(self.heap.strings()?)?.len() {
            return Ok(Action::Build(Product::Spelling(source)));
        }
        let filler = if let Some(arg) = args.second {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            let Some(part) = Spelling::new(arg)? else {
                return Ok(TYPE);
            };
            if part.units(self.heap.strings()?)?.is_empty() {
                return Ok(Action::Build(Product::Spelling(source)));
            }
            Some(part)
        } else {
            None
        };
        Ok(Action::make(
            length,
            Contents::Pad {
                source,
                filler,
                start,
            },
        ))
    }

    async fn html(
        &mut self,
        source: Spelling,
        tag: &'static str,
        attribute: Option<(&'static str, Value)>,
    ) -> Result<Action, Fault<H::Error>> {
        let attribute = if let Some((name, arg)) = attribute {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            let Some(part) = Spelling::new(arg)? else {
                return Ok(TYPE);
            };
            Some((name, part))
        } else {
            None
        };
        let html = Html {
            source,
            tag,
            attribute,
        };
        let mut size = HtmlLength {
            host: self.host,
            budget: self.budget,
            length: 0,
        };
        pin!(html.emit(self.heap.strings()?, &mut size))
            .await
            .map_err(Fault::widen)?;
        Ok(Action::make(size.length, Contents::Html(html)))
    }

    async fn operation(
        &mut self,
        method: StringMethod,
        source: Spelling,
        args: Pair,
    ) -> Result<Action, Fault<H::Error>> {
        let arg = args.first;
        match method {
            StringMethod::At => self.element(source, arg, Element::At),
            StringMethod::CharAt => self.element(source, arg, Element::Char),
            StringMethod::CharCodeAt => self.element(source, arg, Element::Code),
            StringMethod::CodePointAt => self.element(source, arg, Element::Point),
            StringMethod::EndsWith => self.search(source, args, Search::EndsWith, true),
            StringMethod::StartsWith => self.search(source, args, Search::StartsWith, true),
            StringMethod::IndexOf => self.search(source, args, Search::IndexOf, false),
            StringMethod::LastIndexOf => self.search(source, args, Search::LastIndexOf, false),
            StringMethod::Includes => self.search(source, args, Search::IndexOf, true),
            StringMethod::Slice => self.slice(source, args, Slice::Relative),
            StringMethod::Substring => self.slice(source, args, Slice::Absolute),
            StringMethod::Substr => self.slice(source, args, Slice::Length),
            StringMethod::Trim => pin!(self.trim(source, Trim::Both)).await,
            StringMethod::TrimStart => pin!(self.trim(source, Trim::Start)).await,
            StringMethod::TrimEnd => pin!(self.trim(source, Trim::End)).await,
            StringMethod::Repeat => self.repeat(source, arg),
            StringMethod::PadStart => self.pad(source, args, true),
            StringMethod::PadEnd => self.pad(source, args, false),
            StringMethod::IsWellFormed => {
                let text = Text::new(source.units(self.heap.strings()?)?);
                let result = text
                    .is_well_formed(Scan {
                        host: self.host,
                        budget: self.budget,
                    })
                    .await?;
                Ok(Action::Return(Value::Boolean(result)))
            }
            StringMethod::ToWellFormed => {
                let size = source.units(self.heap.strings()?)?.len();
                Ok(Action::make(size, Contents::WellFormed(source)))
            }
            StringMethod::Iterator => Ok(Action::Build(Product::Iterator(source))),
            StringMethod::Constructor => Ok(Action::Build(Product::Spelling(source))),
            StringMethod::Anchor => pin!(self.html(source, "a", Some(("name", arg)))).await,
            StringMethod::Big => pin!(self.html(source, "big", None)).await,
            StringMethod::Blink => pin!(self.html(source, "blink", None)).await,
            StringMethod::Bold => pin!(self.html(source, "b", None)).await,
            StringMethod::Fixed => pin!(self.html(source, "tt", None)).await,
            StringMethod::Fontcolor => pin!(self.html(source, "font", Some(("color", arg)))).await,
            StringMethod::Fontsize => pin!(self.html(source, "font", Some(("size", arg)))).await,
            StringMethod::Italics => pin!(self.html(source, "i", None)).await,
            StringMethod::Link => pin!(self.html(source, "a", Some(("href", arg)))).await,
            StringMethod::Small => pin!(self.html(source, "small", None)).await,
            StringMethod::Strike => pin!(self.html(source, "strike", None)).await,
            StringMethod::Sub => pin!(self.html(source, "sub", None)).await,
            StringMethod::Sup => pin!(self.html(source, "sup", None)).await,
            StringMethod::ToString
            | StringMethod::ValueOf
            | StringMethod::Concat
            | StringMethod::ToLowerCase
            | StringMethod::ToUpperCase
            | StringMethod::ToLocaleLowerCase
            | StringMethod::ToLocaleUpperCase
            | StringMethod::FromCharCode
            | StringMethod::FromCodePoint
            | StringMethod::Raw
            | StringMethod::Replace
            | StringMethod::ReplaceAll
            | StringMethod::Split
            | StringMethod::Next => Err(Fault::InvalidState),
            // string_call handles RegExp hooks and normalization.
            // intl_dispatch routes localeCompare to the collator.
            StringMethod::Match
            | StringMethod::MatchAll
            | StringMethod::Search
            | StringMethod::Normalize
            | StringMethod::LocaleCompare => Err(Fault::Unsupported),
        }
    }

    async fn finish(&mut self, product: Product, args: &[Value]) -> Result<Value, Fault<H::Error>> {
        match product {
            Product::Slice(text, range) => {
                let id = text.intern(self.host, self.budget, self.heap)?;
                Ok(Value::String(
                    pin!(self.heap.intern_slice(self.host, self.budget, id, range)).await?,
                ))
            }
            Product::String(length, contents) => {
                let id = pin!(self.heap.generate_string_funded(
                    self.host,
                    self.budget,
                    length,
                    Generated { contents, args },
                ))
                .await?;
                Ok(Value::String(id))
            }
            Product::Spelling(text) => Ok(Value::String(text.intern(
                self.host,
                self.budget,
                self.heap,
            )?)),
            Product::Iterator(text) => {
                let prototype = self.heap.intrinsic(Intrinsic::StringIteratorPrototype)?;
                let mut batch = self.heap.batch();
                let string = text.intern(self.host, self.budget, &mut batch)?;
                let object = batch.create_string_iterator(
                    self.host,
                    self.budget,
                    string,
                    Some(prototype),
                )?;
                self.budget.check(self.host)?;
                batch.commit();
                Ok(Value::Object(object))
            }
            Product::Next(step) => {
                let mut batch = self.heap.batch();
                let mut context = jillclimb_iterator_result::Resumption::new(batch.realm());
                let (value, done) = if let Some(point) = step.point() {
                    context.enter(&mut batch, step.iterator())?;
                    let mut pair = [0; 2];
                    let id = batch.intern(self.host, self.budget, point.encode(&mut pair))?;
                    (Value::String(id), false)
                } else {
                    (Value::Undefined, true)
                };
                let result = context.create(self.host, self.budget, &mut batch, value, done)?;
                batch.commit_string_step(self.host, self.budget, step)?;
                Ok(Value::Object(result))
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Pair {
    first: Value,
    second: Option<Value>,
}

enum Input {
    Ready(Action),
    Codes(Codes),
    Convert(Value),
    Symbol(SymbolId),
}

enum Action {
    Return(Value),
    Error(ErrorKind),
    Build(Product),
    Search {
        source: Spelling,
        needle: Spelling,
        mode: Search,
        position: i64,
        boolean: bool,
    },
    Wrap {
        source: Wrapper,
        prototype: ObjectId,
    },
}

impl Action {
    const fn make(length: usize, contents: Contents) -> Self {
        Self::generate(length, Source::Text(contents))
    }

    const fn generate(length: usize, source: Source) -> Self {
        if length > Length::MAX.get() {
            return RANGE;
        }
        Self::Build(Product::String(length, source))
    }
}

enum Product {
    String(usize, Source),
    Slice(Spelling, Range<usize>),
    Spelling(Spelling),
    Iterator(Spelling),
    Next(StringStep),
}

impl Product {
    fn storage(&self) -> (usize, usize) {
        match self {
            Self::String(length, _) => (1, *length),
            Self::Slice(..) => (1, 0),
            Self::Spelling(text) => text.inline().map_or((0, 0), |units| (1, units.len())),
            Self::Iterator(text) => text.inline().map_or((1, 0), |units| (2, units.len())),
            Self::Next(step) => match step.point() {
                None => (
                    jillclimb_iterator_result::SLOTS,
                    jillclimb_iterator_result::UNITS,
                ),
                Some(point) => (
                    jillclimb_iterator_result::SLOTS.saturating_add(1),
                    jillclimb_iterator_result::UNITS.saturating_add(point.width()),
                ),
            },
        }
    }
}

#[derive(Clone, Copy)]
enum Element {
    At,
    Char,
    Code,
    Point,
}

#[derive(Clone, Copy)]
enum Slice {
    Relative,
    Absolute,
    Length,
}

/// Argument coercion for the two variadic numeric String constructors.
#[derive(Clone, Copy, Debug)]
pub enum Codes {
    Units,
    Points,
}

impl Codes {
    pub fn point(self, number: f64) -> Option<CodePoint> {
        let value = match self {
            Self::Units => u32::from(to_uint16(number)),
            Self::Points => array_length(number)?,
        };
        CodePoint::new(value)
    }
}

/// The last immutable string conversion within one operand pass. Guest
/// coercions still run separately and each argument pays for its own visit.
pub struct CodeNumbers<'a, H> {
    host: &'a H,
    budget: &'a mut Budget,
    cache: NumberCache<'a>,
}

impl<'a, H: HeapHost> CodeNumbers<'a, H> {
    pub fn new(
        host: &'a H,
        budget: &'a mut Budget,
        heap: &'a Heap<H>,
    ) -> Result<Self, Fault<H::Error>> {
        heap.check_payer(budget)?;
        Ok(Self {
            host,
            budget,
            cache: NumberCache::new(heap.strings()?),
        })
    }

    pub async fn visit(&mut self) -> Result<(), Fault<H::Error>> {
        self.budget.charge_fuel(self.host, 1).await?;
        Ok(())
    }

    pub async fn convert(&mut self, arg: Value) -> Result<Option<f64>, Fault<H::Error>> {
        self.budget.check(self.host)?;
        pin!(self.cache.convert(self.host, self.budget, arg)).await
    }
}

/// The emission pass already borrows its payer and source together.
struct NumberCache<'a> {
    strings: Strings<'a>,
    previous: Option<(StringId, f64)>,
}

impl<'a> NumberCache<'a> {
    const fn new(strings: Strings<'a>) -> Self {
        Self {
            strings,
            previous: None,
        }
    }

    async fn convert<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        arg: Value,
    ) -> Result<Option<f64>, Fault<H::Error>>
    where
        H: Host,
    {
        let Value::String(id) = arg else {
            return to_number_in(host, budget, self.strings, arg);
        };
        if let Some((previous, value)) = self.previous
            && previous == id
        {
            return Ok(Some(value));
        }
        let mut number = StringNumber::start();
        for &unit in self.strings.get(id).ok_or(Fault::InvalidState)? {
            budget.charge_fuel(host, 1).await?;
            if !number.push(unit) {
                break;
            }
        }
        let value = number.finish();
        self.previous = Some((id, value));
        Ok(Some(value))
    }
}

enum Source {
    Codes(Codes),
    Text(Contents),
}

struct Generated<'a> {
    contents: Source,
    args: &'a [Value],
}

impl<H: Host> Generate<H> for Generated<'_> {
    async fn generate(
        self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        units: &mut UnitWriter<'_>,
    ) -> Result<(), Fault<H::Error>> {
        let mut writer = Writer {
            host,
            budget,
            units,
        };
        match self.contents {
            Source::Codes(codes) => pin!(writer.codes(strings, codes, self.args)).await,
            Source::Text(text) => pin!(writer.write(strings, text, self.args))
                .await
                .map_err(Fault::widen),
        }
    }
}

enum Contents {
    Empty,
    Concat(Value),
    Part(Spelling, Range<usize>),
    Repeat(Spelling),
    Pad {
        source: Spelling,
        filler: Option<Spelling>,
        start: bool,
    },
    WellFormed(Spelling),
    Html(Html),
}

struct Html {
    source: Spelling,
    tag: &'static str,
    attribute: Option<(&'static str, Spelling)>,
}

impl Html {
    /// Annex B `CreateHTML` escapes only double quotes in the attribute.
    async fn emit(
        &self,
        strings: Strings<'_>,
        output: &mut impl HtmlSink,
    ) -> Result<(), Fault<Infallible>> {
        output.append(&[0x3c]).await?;
        for unit in self.tag.encode_utf16() {
            output.append(&[unit]).await?;
        }
        if let Some((name, ref value)) = self.attribute {
            output.append(&[0x20]).await?;
            for unit in name.encode_utf16() {
                output.append(&[unit]).await?;
            }
            output.append(&[0x3d, 0x22]).await?;
            for &unit in value.units(strings)? {
                if unit == 0x22 {
                    output.append(&b"&quot;".map(u16::from)).await?;
                } else {
                    output.append(&[unit]).await?;
                }
            }
            output.append(&[0x22]).await?;
        }
        output.append(&[0x3e]).await?;
        output.append(self.source.units(strings)?).await?;
        output.append(&[0x3c, 0x2f]).await?;
        for unit in self.tag.encode_utf16() {
            output.append(&[unit]).await?;
        }
        output.append(&[0x3e]).await
    }
}

trait HtmlSink {
    fn append(
        &mut self,
        units: &[u16],
    ) -> impl Future<Output = Result<(), Fault<Infallible>>> + Send;
}

struct HtmlLength<'a, C> {
    host: &'a C,
    budget: &'a mut Budget,
    length: usize,
}

impl<C: Cancellation> HtmlSink for HtmlLength<'_, C> {
    async fn append(&mut self, units: &[u16]) -> Result<(), Fault<Infallible>> {
        self.budget.fuel(self.host, 1).await.map_err(Stop::fault)?;
        self.length = self
            .length
            .checked_add(units.len())
            .ok_or(Fault::Overflow)?;
        Ok(())
    }
}

struct Writer<'a, 'u, C> {
    host: &'a C,
    budget: &'a mut Budget,
    units: &'a mut UnitWriter<'u>,
}

impl<H: Host> Writer<'_, '_, H> {
    async fn codes(
        &mut self,
        strings: Strings<'_>,
        codes: Codes,
        args: &[Value],
    ) -> Result<(), Fault<H::Error>> {
        let mut numbers = NumberCache::new(strings);
        let mut pair = [0; 2];
        for &arg in args {
            let Some(value) = pin!(numbers.convert(self.host, self.budget, arg)).await? else {
                return Err(Fault::InvalidState);
            };
            let Some(point) = codes.point(value) else {
                return Err(Fault::InvalidState);
            };
            if let Err(error) = self.extend(point.encode(&mut pair).iter().copied()).await {
                return Err(error.widen());
            }
        }
        Ok(())
    }
}

impl<C: Cancellation> HtmlSink for Writer<'_, '_, C> {
    async fn append(&mut self, units: &[u16]) -> Result<(), Fault<Infallible>> {
        self.extend(units.iter().copied()).await
    }
}

// Output storage is already borrowed. Producing text needs only the
// cancellation signal, with no host service error in the metered loops.
impl<C: Cancellation> Writer<'_, '_, C> {
    async fn write(
        &mut self,
        strings: Strings<'_>,
        contents: Contents,
        args: &[Value],
    ) -> Result<(), Fault<Infallible>> {
        match contents {
            Contents::Empty => Ok(()),
            Contents::Html(html) => pin!(html.emit(strings, self)).await,
            Contents::Concat(source) => {
                for arg in core::iter::once(source).chain(args.iter().copied()) {
                    self.budget.fuel(self.host, 1).await.map_err(Stop::fault)?;
                    let part = Spelling::converted(arg)?;
                    self.extend(part.units(strings)?.iter().copied()).await?;
                }
                Ok(())
            }
            Contents::Part(source, range) => {
                let part = source
                    .units(strings)?
                    .get(range)
                    .ok_or(Fault::InvalidState)?;
                self.extend(part.iter().copied()).await
            }
            Contents::Repeat(source) => {
                self.extend(
                    source
                        .units(strings)?
                        .iter()
                        .copied()
                        .cycle()
                        .take(self.units.remaining()),
                )
                .await
            }
            Contents::Pad {
                source,
                filler,
                start,
            } => {
                let text = source.units(strings)?;
                let fill = if let Some(value) = &filler {
                    value.units(strings)?
                } else {
                    &[0x20]
                };
                let count = self
                    .units
                    .remaining()
                    .checked_sub(text.len())
                    .ok_or(Fault::InvalidState)?;
                if !start {
                    self.extend(text.iter().copied()).await?;
                }
                self.extend(fill.iter().copied().cycle().take(count))
                    .await?;
                if start {
                    self.extend(text.iter().copied()).await?;
                }
                Ok(())
            }
            Contents::WellFormed(source) => {
                let mut pair = [0; 2];
                for point in char::decode_utf16(source.units(strings)?.iter().copied()) {
                    let scalar = point.unwrap_or(char::REPLACEMENT_CHARACTER);
                    self.extend(scalar.encode_utf16(&mut pair).iter().copied())
                        .await?;
                }
                Ok(())
            }
        }
    }

    async fn extend(
        &mut self,
        units: impl IntoIterator<Item = u16>,
    ) -> Result<(), Fault<Infallible>> {
        for unit in units {
            self.budget.fuel(self.host, 1).await.map_err(Stop::fault)?;
            self.units.push(unit)?;
        }
        Ok(())
    }
}

pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: StringMethod,
    call: Call<'_>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Err(stop) = budget.poll(host) {
        return Err(stop.fault());
    }
    if jillclimb_string_case::handles(method) {
        return match pin!(jillclimb_string_case::begin(
            host, budget, heap, method, call
        ))
        .await?
        {
            CallStep::Complete(outcome) => Ok(outcome),
            CallStep::Call { .. } | CallStep::Forward { .. } => Err(Fault::Unsupported),
        };
    }
    if method == StringMethod::Raw {
        // string_arguments owns the reads, guest calls and register window.
        return Err(Fault::InvalidState);
    }
    if let Some(method) = jillclimb_string_replace::Method::select(method) {
        return pin!(jillclimb_string_replace::call(
            host, budget, heap, method, call
        ))
        .await;
    }
    if method == StringMethod::Split {
        return pin!(jillclimb_string_split::call(host, budget, heap, call)).await;
    }
    let mut ctx = Context { host, budget, heap };

    let action = match ctx.start(method, call)? {
        Input::Ready(action) => action,
        Input::Codes(codes) => pin!(ctx.codes(call.args, codes)).await?,
        Input::Symbol(id) => {
            let id = pin!(jillclimb_symbol_builtin::descriptive_string(
                host, ctx.budget, ctx.heap, id
            ))
            .await?;
            Action::Return(Value::String(id))
        }
        Input::Convert(value) => {
            ctx.budget.charge_fuel(host, 1).await?;
            ctx.heap.check_value(value)?;
            let source = match Spelling::new(value) {
                Ok(Some(spelling)) => spelling,
                Ok(None) => return Ok(BuiltinStep::Error(ErrorKind::Type)),
                Err(error) => return Err(error.widen()),
            };
            let second = call.arg(1);
            let args = Pair {
                first: call.arg(0),
                second: (!matches!(second, Value::Undefined)).then_some(second),
            };
            pin!(ctx.operation(method, source, args)).await?
        }
    };
    pin!(finish(ctx, action, call.args)).await
}

/// Apply a fixed method after checking and converting the original
/// receiver. An absent second operand selects the method's default.
/// A present operand can itself be the result of an object conversion.
pub async fn apply<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: StringMethod,
    source: Spelling,
    first: Value,
    second: Option<Value>,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let mut ctx = Context { host, budget, heap };
    let action = pin!(ctx.operation(method, source, Pair { first, second })).await?;
    pin!(finish(ctx, action, &[])).await
}

/// Join converted primitives without publishing intermediate spellings.
/// Null and undefined are valid results of an object's conversion.
pub async fn join<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    first: Value,
    rest: &[Value],
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let mut ctx = Context { host, budget, heap };
    let action = ctx.concat(first, rest)?;
    pin!(finish(ctx, action, rest)).await
}

async fn finish<H>(
    mut ctx: Context<'_, H>,
    action: Action,
    args: &[Value],
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    let host = ctx.host;
    match action {
        Action::Return(value) => Ok(BuiltinStep::Return(value)),
        Action::Search {
            source,
            needle,
            mode,
            position,
            boolean,
        } => {
            let strings = ctx.heap.strings()?;
            let offset = pin!(Text::new(source.units(strings)?).find(
                mode,
                needle.units(strings)?,
                position,
                host,
                ctx.budget
            ))
            .await
            .map_err(jillclimb_policy::Stop::fault)?;
            let result = if boolean {
                Value::Boolean(offset.is_some())
            } else if let Some(offset) = offset {
                Value::Number(Length::new(offset).ok_or(Fault::Overflow)?.number())
            } else {
                Value::Number(-1.0)
            };
            Ok(BuiltinStep::Return(result))
        }
        Action::Error(error) => Ok(BuiltinStep::Error(error)),
        Action::Wrap { source, prototype } => {
            pin!(source.create(host, ctx.budget, ctx.heap, prototype)).await
        }
        Action::Build(product) => {
            let (slots, units) = product.storage();
            pin!(ctx.heap.reserve(host, ctx.budget, slots, units)).await?;
            Ok(BuiltinStep::Return(pin!(ctx.finish(product, args)).await?))
        }
    }
}
