//! Native String built-ins. Only immutable string handles survive heap growth.

#![forbid(unsafe_code)]
#![no_std]

use core::ops::Range;
use core::pin::pin;
use core::slice::IterMut;

use binary::{to_integer_saturating, to_uint16};
use call::{BuiltinStep, Call, ErrorKind};
use case_mapping::{Case, CaseMapping, Language};
use coerce::{to_number, to_number_in, to_string};
use heap::{Heap, HeapHost, ObjectKind, Strings};
use intrinsic::{Intrinsic, StringMethod};
use length::{Length, array_length};
use policy::{Budget, Fault, Resource};
use strings::{Search, Text, Trim};
use to_object::get_prototype_from_constructor;
use utf16::CodePoint;
use value::{ObjectId, StringId, SymbolId, Value};

const TYPE: Action = Action::Error(ErrorKind::Type);
const RANGE: Action = Action::Error(ErrorKind::Range);

struct Context<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
}

impl<H: HeapHost> Context<'_, H> {
    fn start(&mut self, method: StringMethod, call: Call<'_>) -> Result<Input, Fault<H::Error>> {
        if method == StringMethod::Constructor {
            if call.args.is_empty() {
                return Ok(Input::Ready(self.construct(None, call.new_target)?));
            }
            let value = call.arg(0);
            if call.new_target.is_none()
                && let Value::Symbol(id) = value
            {
                return Ok(Input::Symbol(id));
            }
            return Ok(Input::Convert(value));
        }
        if call.new_target.is_some() {
            return Ok(Input::Ready(TYPE));
        }
        if matches!(method, StringMethod::ValueOf | StringMethod::ToString) {
            return Ok(Input::Ready(self.string_value(call.receiver)?));
        }
        if method == StringMethod::FromCharCode {
            return Ok(Input::Ready(self.codes(call.args, Codes::Units)?));
        }
        if method == StringMethod::FromCodePoint {
            return Ok(Input::Ready(self.codes(call.args, Codes::Points)?));
        }
        if method == StringMethod::Next {
            return Ok(Input::Ready(self.next(call.receiver)?));
        }
        if matches!(call.receiver, Value::Null | Value::Undefined) {
            return Ok(Input::Ready(TYPE));
        }
        if method == StringMethod::Concat {
            return Ok(Input::Ready(self.concat(call.receiver, call.args)?));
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

    fn construct(
        &mut self,
        source: Option<StringId>,
        new_target: Option<ObjectId>,
    ) -> Result<Action, Fault<H::Error>> {
        let Some(target) = new_target else {
            return Ok(if let Some(source) = source {
                Action::Return(Value::String(source))
            } else {
                Action::Build(Product::String(0, Contents::Empty))
            });
        };
        let prototype = get_prototype_from_constructor(
            self.host,
            self.budget,
            self.heap,
            target,
            Intrinsic::StringPrototype,
        )?;
        Ok(Action::Wrap { source, prototype })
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

    fn next(&self, receiver: Value) -> Result<Action, Fault<H::Error>> {
        let Value::Object(iterator) = receiver else {
            return Ok(TYPE);
        };
        let ObjectKind::StringIterator { string, index } = self.heap.kind(iterator)? else {
            return Ok(TYPE);
        };
        let text = self.heap.string(string)?;
        if index > text.len()
            || (index > 0
                && CodePoint::at(text, index.saturating_sub(1)).is_some_and(|c| c.width() == 2))
        {
            return Err(Fault::InvalidState);
        }
        let point = CodePoint::at(text, index);
        let index = index
            .checked_add(point.map_or(0, CodePoint::width))
            .ok_or(Fault::Overflow)?;
        Ok(Action::Build(Product::Next {
            iterator,
            string,
            index,
            point,
        }))
    }

    fn codes(&mut self, args: &[Value], codes: Codes) -> Result<Action, Fault<H::Error>> {
        let mut length = 0_usize;
        for &arg in args {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            // Both passes below must be free of observable conversions.
            if matches!(arg, Value::Object(_)) {
                return Err(Fault::Unsupported);
            }
            let Some(number) = to_number(self.host, self.budget, self.heap, arg)? else {
                return Ok(TYPE);
            };
            let Some(point) = codes.point(number) else {
                return Ok(RANGE);
            };
            length = length.checked_add(point.width()).ok_or(Fault::Overflow)?;
        }
        Ok(Action::make(length, Contents::Codes(codes)))
    }

    fn concat(&mut self, source: Value, args: &[Value]) -> Result<Action, Fault<H::Error>> {
        let Some(first) = coerce::Text::new(source)? else {
            return Ok(TYPE);
        };
        let size = first.units(self.heap.strings()?)?.len();
        let mut length = size;
        for &arg in args {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            let Some(part) = coerce::Text::new(arg)? else {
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
        source: StringId,
        arg: Value,
        element: Element,
    ) -> Result<Action, Fault<H::Error>> {
        let Some(index) = to_number(self.host, self.budget, self.heap, arg)? else {
            return Ok(TYPE);
        };
        let index = to_integer_saturating(index);
        let text = Text::new(self.heap.string(source)?);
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
        source: StringId,
        call: Call<'_>,
        mode: Search,
        boolean: bool,
    ) -> Result<Action, Fault<H::Error>> {
        let value = call.arg(0);
        if boolean && matches!(value, Value::Object(_)) {
            // TODO(anp) suspend for IsRegExp before converting the search argument.
            return Err(Fault::Unsupported);
        }
        self.budget.charge(self.host, Resource::Fuel, 1)?;
        let Some(needle) = coerce::Text::new(value)? else {
            return Ok(TYPE);
        };
        let arg = call.arg(1);
        let Some(number) = to_number(self.host, self.budget, self.heap, arg)? else {
            return Ok(TYPE);
        };
        let position = if (mode == Search::EndsWith && matches!(arg, Value::Undefined))
            || (mode == Search::LastIndexOf && number.is_nan())
        {
            i64::MAX
        } else {
            to_integer_saturating(number)
        };
        let text = Text::new(self.heap.string(source)?);
        let offset = text.search(mode, needle.units(self.heap.strings()?)?, position, || {
            self.budget.charge(self.host, Resource::Fuel, 1)
        })?;
        let result = if boolean {
            Value::Boolean(offset.is_some())
        } else if let Some(offset) = offset {
            Value::Number(Length::new(offset).ok_or(Fault::Overflow)?.number())
        } else {
            Value::Number(-1.0)
        };
        Ok(Action::Return(result))
    }

    fn slice(
        &mut self,
        source: StringId,
        call: Call<'_>,
        mode: Slice,
    ) -> Result<Action, Fault<H::Error>> {
        let Some(start) = to_number(self.host, self.budget, self.heap, call.arg(0))? else {
            return Ok(TYPE);
        };
        let start = to_integer_saturating(start);
        let end = if matches!(call.arg(1), Value::Undefined) {
            i64::MAX
        } else {
            let Some(end) = to_number(self.host, self.budget, self.heap, call.arg(1))? else {
                return Ok(TYPE);
            };
            to_integer_saturating(end)
        };
        let text = Text::new(self.heap.string(source)?);
        let range = match mode {
            Slice::Relative => text.slice(start, end),
            Slice::Absolute => text.substring(start, end),
            Slice::Length => text.substr(start, end),
        };
        self.part(source, range)
    }

    fn trim(&mut self, source: StringId, mode: Trim) -> Result<Action, Fault<H::Error>> {
        let text = Text::new(self.heap.string(source)?);
        let range = text.trim(mode, || self.budget.charge(self.host, Resource::Fuel, 1))?;
        self.part(source, range)
    }

    fn part(&self, source: StringId, range: Range<usize>) -> Result<Action, Fault<H::Error>> {
        if range.start == 0 && range.end == self.heap.string(source)?.len() {
            return Ok(Action::Return(Value::String(source)));
        }
        Ok(Action::make(range.len(), Contents::Part(source, range)))
    }

    fn repeat(&mut self, source: StringId, arg: Value) -> Result<Action, Fault<H::Error>> {
        let Some(number) = to_number(self.host, self.budget, self.heap, arg)? else {
            return Ok(TYPE);
        };
        let count = to_integer_saturating(number);
        if count < 0 || number.is_infinite() {
            return Ok(RANGE);
        }
        let size = self.heap.string(source)?.len();
        if count == 1 || size == 0 {
            return Ok(Action::Return(Value::String(source)));
        }
        let count = usize::try_from(count).map_err(|_| Fault::Overflow)?;
        let Some(length) = count.checked_mul(size) else {
            return Ok(RANGE);
        };
        Ok(Action::make(length, Contents::Repeat(source)))
    }

    fn pad(
        &mut self,
        source: StringId,
        call: Call<'_>,
        start: bool,
    ) -> Result<Action, Fault<H::Error>> {
        let Some(number) = to_number(self.host, self.budget, self.heap, call.arg(0))? else {
            return Ok(TYPE);
        };
        let length = Length::from_number(number).get();
        if length <= self.heap.string(source)?.len() {
            return Ok(Action::Return(Value::String(source)));
        }
        let arg = call.arg(1);
        let filler = if matches!(arg, Value::Undefined) {
            None
        } else {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            let Some(part) = coerce::Text::new(arg)? else {
                return Ok(TYPE);
            };
            if part.units(self.heap.strings()?)?.is_empty() {
                return Ok(Action::Return(Value::String(source)));
            }
            Some(part)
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

    fn case(
        &mut self,
        source: StringId,
        case: Case,
        language: Language,
    ) -> Result<Action, Fault<H::Error>> {
        let mut length = 0_usize;
        for chunk in CaseMapping::new(self.heap.string(source)?, case, language) {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            length = length.checked_add(chunk.len()).ok_or(Fault::Overflow)?;
        }
        Ok(Action::make(length, Contents::Case(source, case, language)))
    }

    fn html(
        &mut self,
        source: StringId,
        tag: &'static str,
        attribute: Option<(&'static str, Value)>,
    ) -> Result<Action, Fault<H::Error>> {
        let attribute = if let Some((name, arg)) = attribute {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            let Some(part) = coerce::Text::new(arg)? else {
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
        let mut length = 0_usize;
        html.emit(self.heap.strings()?, |units| {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            length = length.checked_add(units.len()).ok_or(Fault::Overflow)?;
            Ok(())
        })?;
        Ok(Action::make(length, Contents::Html(html)))
    }

    fn operation(
        &mut self,
        method: StringMethod,
        source: StringId,
        call: Call<'_>,
        language: Language,
    ) -> Result<Action, Fault<H::Error>> {
        let arg = call.arg(0);
        match method {
            StringMethod::At => self.element(source, arg, Element::At),
            StringMethod::CharAt => self.element(source, arg, Element::Char),
            StringMethod::CharCodeAt => self.element(source, arg, Element::Code),
            StringMethod::CodePointAt => self.element(source, arg, Element::Point),
            StringMethod::EndsWith => self.search(source, call, Search::EndsWith, true),
            StringMethod::StartsWith => self.search(source, call, Search::StartsWith, true),
            StringMethod::IndexOf => self.search(source, call, Search::IndexOf, false),
            StringMethod::LastIndexOf => self.search(source, call, Search::LastIndexOf, false),
            StringMethod::Includes => self.search(source, call, Search::IndexOf, true),
            StringMethod::Slice => self.slice(source, call, Slice::Relative),
            StringMethod::Substring => self.slice(source, call, Slice::Absolute),
            StringMethod::Substr => self.slice(source, call, Slice::Length),
            StringMethod::Trim => self.trim(source, Trim::Both),
            StringMethod::TrimStart => self.trim(source, Trim::Start),
            StringMethod::TrimEnd => self.trim(source, Trim::End),
            StringMethod::Repeat => self.repeat(source, arg),
            StringMethod::PadStart => self.pad(source, call, true),
            StringMethod::PadEnd => self.pad(source, call, false),
            StringMethod::IsWellFormed => {
                let text = Text::new(self.heap.string(source)?);
                let result =
                    text.is_well_formed(|| self.budget.charge(self.host, Resource::Fuel, 1))?;
                Ok(Action::Return(Value::Boolean(result)))
            }
            StringMethod::ToWellFormed => {
                let size = self.heap.string(source)?.len();
                Ok(Action::make(size, Contents::WellFormed(source)))
            }
            StringMethod::ToLowerCase | StringMethod::ToLocaleLowerCase => {
                self.case(source, Case::Lower, language)
            }
            StringMethod::ToUpperCase | StringMethod::ToLocaleUpperCase => {
                self.case(source, Case::Upper, language)
            }
            StringMethod::Iterator => Ok(Action::Build(Product::Iterator(source))),
            StringMethod::Constructor => self.construct(Some(source), call.new_target),
            StringMethod::Anchor => self.html(source, "a", Some(("name", arg))),
            StringMethod::Big => self.html(source, "big", None),
            StringMethod::Blink => self.html(source, "blink", None),
            StringMethod::Bold => self.html(source, "b", None),
            StringMethod::Fixed => self.html(source, "tt", None),
            StringMethod::Fontcolor => self.html(source, "font", Some(("color", arg))),
            StringMethod::Fontsize => self.html(source, "font", Some(("size", arg))),
            StringMethod::Italics => self.html(source, "i", None),
            StringMethod::Link => self.html(source, "a", Some(("href", arg))),
            StringMethod::Small => self.html(source, "small", None),
            StringMethod::Strike => self.html(source, "strike", None),
            StringMethod::Sub => self.html(source, "sub", None),
            StringMethod::Sup => self.html(source, "sup", None),
            StringMethod::ToString
            | StringMethod::ValueOf
            | StringMethod::Concat
            | StringMethod::FromCharCode
            | StringMethod::FromCodePoint
            | StringMethod::Raw
            | StringMethod::Replace
            | StringMethod::ReplaceAll
            | StringMethod::Split
            | StringMethod::Next => Err(Fault::InvalidState),
            // TODO(anp) wire RegExp and Intl operations.
            StringMethod::Match
            | StringMethod::MatchAll
            | StringMethod::Search
            | StringMethod::Normalize
            | StringMethod::LocaleCompare => Err(Fault::Unsupported),
        }
    }

    fn finish(&mut self, product: Product, args: &[Value]) -> Result<Value, Fault<H::Error>> {
        match product {
            Product::String(length, contents) => {
                let id = self.heap.create_string(
                    self.host,
                    self.budget,
                    length,
                    |strings, units, budget| {
                        let mut writer = Writer {
                            host: self.host,
                            budget,
                            units: units.iter_mut(),
                        };
                        writer.write(strings, contents, args)?;
                        if writer.units.len() != 0 {
                            return Err(Fault::InvalidState);
                        }
                        Ok(length)
                    },
                )?;
                Ok(Value::String(id))
            }
            Product::Iterator(string) => {
                let prototype = self.heap.intrinsic(Intrinsic::StringIteratorPrototype)?;
                let object = self.heap.create_object(
                    self.host,
                    self.budget,
                    ObjectKind::StringIterator { string, index: 0 },
                    Some(prototype),
                )?;
                Ok(Value::Object(object))
            }
            Product::Next {
                iterator,
                string,
                index,
                point,
            } => {
                let mut batch = self.heap.batch();
                let value = if let Some(point) = point {
                    let mut pair = [0; 2];
                    Value::String(batch.intern(self.host, self.budget, point.encode(&mut pair))?)
                } else {
                    Value::Undefined
                };
                let result = iterator_result::create(
                    self.host,
                    self.budget,
                    &mut batch,
                    value,
                    point.is_none(),
                )?;
                batch.commit_kind(
                    self.host,
                    self.budget,
                    iterator,
                    ObjectKind::StringIterator { string, index },
                )?;
                Ok(Value::Object(result))
            }
        }
    }
}

enum Input {
    Ready(Action),
    Convert(Value),
    Symbol(SymbolId),
}

enum Action {
    Return(Value),
    Error(ErrorKind),
    Build(Product),
    Wrap {
        source: Option<StringId>,
        prototype: ObjectId,
    },
}

impl Action {
    const fn make(length: usize, contents: Contents) -> Self {
        if length > Length::MAX.get() {
            return RANGE;
        }
        Self::Build(Product::String(length, contents))
    }
}

enum Product {
    String(usize, Contents),
    Iterator(StringId),
    Next {
        iterator: ObjectId,
        string: StringId,
        index: usize,
        point: Option<CodePoint>,
    },
}

impl Product {
    const fn storage(&self) -> (usize, usize) {
        match self {
            Self::String(length, _) => (1, *length),
            Self::Iterator(_) => (1, 0),
            Self::Next { point: None, .. } => (iterator_result::SLOTS, iterator_result::UNITS),
            Self::Next {
                point: Some(point), ..
            } => (
                iterator_result::SLOTS.saturating_add(1),
                iterator_result::UNITS.saturating_add(point.width()),
            ),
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

enum Contents {
    Empty,
    Codes(Codes),
    Concat(Value),
    Part(StringId, Range<usize>),
    Repeat(StringId),
    Pad {
        source: StringId,
        filler: Option<coerce::Text>,
        start: bool,
    },
    WellFormed(StringId),
    Case(StringId, Case, Language),
    Html(Html),
}

struct Html {
    source: StringId,
    tag: &'static str,
    attribute: Option<(&'static str, coerce::Text)>,
}

impl Html {
    /// Annex B `CreateHTML` escapes only double quotes in the attribute.
    fn emit<E>(
        &self,
        strings: Strings<'_>,
        mut write: impl FnMut(&[u16]) -> Result<(), Fault<E>>,
    ) -> Result<(), Fault<E>> {
        write(&[0x3c])?;
        for unit in self.tag.encode_utf16() {
            write(&[unit])?;
        }
        if let Some((name, ref value)) = self.attribute {
            write(&[0x20])?;
            for unit in name.encode_utf16() {
                write(&[unit])?;
            }
            write(&[0x3d, 0x22])?;
            for &unit in value.units(strings)? {
                if unit == 0x22 {
                    write(&b"&quot;".map(u16::from))?;
                } else {
                    write(&[unit])?;
                }
            }
            write(&[0x22])?;
        }
        write(&[0x3e])?;
        write(strings.get(self.source).ok_or(Fault::InvalidState)?)?;
        write(&[0x3c, 0x2f])?;
        for unit in self.tag.encode_utf16() {
            write(&[unit])?;
        }
        write(&[0x3e])
    }
}

struct Writer<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    units: IterMut<'a, u16>,
}

impl<H: HeapHost> Writer<'_, H> {
    fn write(
        &mut self,
        strings: Strings<'_>,
        contents: Contents,
        args: &[Value],
    ) -> Result<(), Fault<H::Error>> {
        let get = |id| strings.get(id).ok_or(Fault::InvalidState);
        match contents {
            Contents::Empty => Ok(()),
            Contents::Html(html) => html.emit(strings, |units| self.extend(units.iter().copied())),
            Contents::Codes(codes) => {
                let mut pair = [0; 2];
                for &arg in args {
                    let value = to_number_in(self.host, self.budget, strings, arg)?
                        .ok_or(Fault::InvalidState)?;
                    let point = codes.point(value).ok_or(Fault::InvalidState)?;
                    self.extend(point.encode(&mut pair).iter().copied())?;
                }
                Ok(())
            }
            Contents::Concat(source) => {
                for arg in core::iter::once(source).chain(args.iter().copied()) {
                    self.budget.charge(self.host, Resource::Fuel, 1)?;
                    let part = coerce::Text::new(arg)?.ok_or(Fault::InvalidState)?;
                    self.extend(part.units(strings)?.iter().copied())?;
                }
                Ok(())
            }
            Contents::Part(source, range) => {
                let part = get(source)?.get(range).ok_or(Fault::InvalidState)?;
                self.extend(part.iter().copied())
            }
            Contents::Repeat(source) => {
                self.extend(get(source)?.iter().copied().cycle().take(self.units.len()))
            }
            Contents::Pad {
                source,
                filler,
                start,
            } => {
                let text = get(source)?;
                let fill = if let Some(value) = &filler {
                    value.units(strings)?
                } else {
                    &[0x20]
                };
                let count = self
                    .units
                    .len()
                    .checked_sub(text.len())
                    .ok_or(Fault::InvalidState)?;
                if !start {
                    self.extend(text.iter().copied())?;
                }
                self.extend(fill.iter().copied().cycle().take(count))?;
                if start {
                    self.extend(text.iter().copied())?;
                }
                Ok(())
            }
            Contents::WellFormed(source) => {
                let mut pair = [0; 2];
                for point in char::decode_utf16(get(source)?.iter().copied()) {
                    let scalar = point.unwrap_or(char::REPLACEMENT_CHARACTER);
                    self.extend(scalar.encode_utf16(&mut pair).iter().copied())?;
                }
                Ok(())
            }
            Contents::Case(source, case, language) => {
                for chunk in CaseMapping::new(get(source)?, case, language) {
                    // A context lookahead consumes work even if it emits no code units.
                    self.budget.charge(self.host, Resource::Fuel, 1)?;
                    self.extend(chunk.iter().copied())?;
                }
                Ok(())
            }
        }
    }

    fn extend(&mut self, units: impl IntoIterator<Item = u16>) -> Result<(), Fault<H::Error>> {
        for unit in units {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            *self.units.next().ok_or(Fault::Capacity)? = unit;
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
    budget.check(host)?;
    if method == StringMethod::Raw {
        return pin!(string_raw::call(host, budget, heap, call)).await;
    }
    if matches!(method, StringMethod::Replace | StringMethod::ReplaceAll) {
        return pin!(string_replace::call(host, budget, heap, method, call)).await;
    }
    if method == StringMethod::Split {
        return pin!(string_split::call(host, budget, heap, call)).await;
    }
    let mut ctx = Context { host, budget, heap };

    let action = match ctx.start(method, call)? {
        Input::Ready(action) => action,
        Input::Symbol(id) => {
            let id = pin!(symbol_builtin::descriptive_string(
                host, ctx.budget, ctx.heap, id
            ))
            .await?;
            Action::Return(Value::String(id))
        }
        Input::Convert(value) => {
            let Some(source) = pin!(to_string(host, ctx.budget, ctx.heap, value)).await? else {
                return Ok(BuiltinStep::Error(ErrorKind::Type));
            };
            let language = if matches!(
                method,
                StringMethod::ToLocaleLowerCase | StringMethod::ToLocaleUpperCase
            ) {
                let first =
                    pin!(locale_list::first(host, ctx.budget, ctx.heap, call.arg(0))).await?;
                match first {
                    Err(error) => return Ok(BuiltinStep::Error(error)),
                    Ok(None) => Language::Default,
                    Ok(Some(id)) => case_language(ctx.heap.string(id)?),
                }
            } else {
                Language::Default
            };
            ctx.operation(method, source, call, language)?
        }
    };
    pin!(finish(ctx, action, call.args)).await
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
        Action::Error(error) => Ok(BuiltinStep::Error(error)),
        Action::Wrap { source, prototype } => {
            pin!(wrap(host, ctx.budget, ctx.heap, source, prototype)).await
        }
        Action::Build(product) => {
            let (slots, units) = product.storage();
            pin!(ctx.heap.reserve(host, ctx.budget, slots, units)).await?;
            Ok(BuiltinStep::Return(ctx.finish(product, args)?))
        }
    }
}

/// Finish String construction after resolving the new target's prototype.
pub async fn wrap<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: Option<StringId>,
    prototype: ObjectId,
) -> Result<BuiltinStep, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    heap.kind(prototype)?;
    let slots = if let Some(id) = source {
        heap.string(id)?;
        1
    } else {
        2
    };
    pin!(heap.reserve(host, budget, slots, 0)).await?;
    let mut batch = heap.batch();
    let string = if let Some(id) = source {
        id
    } else {
        batch.intern(host, budget, &[])?
    };
    let object = batch.create_object(host, budget, ObjectKind::String(string), Some(prototype))?;
    budget.check(host)?;
    batch.commit();
    Ok(BuiltinStep::Return(Value::Object(object)))
}

/// Prefix lookup for the UCD's three locale-sensitive case mappings.
/// The locale list has already checked every tag for well-formedness.
fn case_language(tag: &[u16]) -> Language {
    let mut name = [0; 3];
    let mut bytes = name.iter_mut();
    for &unit in tag {
        if unit == u16::from(b'-') {
            break;
        }
        let Some(byte) = bytes.next() else {
            return Language::Default;
        };
        let Ok(letter) = u8::try_from(unit) else {
            return Language::Default;
        };
        *byte = letter.to_ascii_lowercase();
    }
    // TODO(anp) remove CLDR 49 aliases once locale_list returns canonical tags.
    match &name {
        b"tr\0" | b"az\0" | b"tur" | b"aze" | b"azj" => Language::Turkic,
        b"lt\0" | b"lit" => Language::Lithuanian,
        _ => Language::Default,
    }
}
