//! ECMA-402 `Intl.Collator` and `String.prototype.localeCompare`.

#![forbid(unsafe_code)]
#![no_std]

use core::cmp::Ordering;
use core::fmt::Write;
use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::{Text, to_boolean};
use jillclimb_collator_style::{CaseFirst, Collation, Locale, Options, Order, Sensitivity, Usage};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intl_option::Kind;
use jillclimb_intl_record::{Data, Size};
use jillclimb_intrinsic::{Builtin, CollatorMethod, Intrinsic, StringMethod};
use jillclimb_language_tag::{Keyword, LanguageTag, is_well_formed_type};
use jillclimb_policy::{Budget, Fault, Resource, Stop};
use jillclimb_utf16::Writer;
use jillclimb_value::{ObjectId, StringId, Value};

const PROTOTYPE: Intrinsic = Intrinsic::CollatorPrototype;
const TYPE: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));
const FIELDS: &[(Field, &str, Kind)] = &[
    (Field::Usage, "usage", Kind::String),
    (Field::Matcher, "localeMatcher", Kind::String),
    (Field::Collation, "collation", Kind::String),
    (Field::Numeric, "numeric", Kind::Raw),
    (Field::CaseFirst, "caseFirst", Kind::String),
    (Field::Sensitivity, "sensitivity", Kind::String),
    (Field::Punctuation, "ignorePunctuation", Kind::Raw),
];

/// Resumable observable reads on the initiating guest frame.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Prototype(ObjectId),
    Strings(Comparison, Option<Value>, jillclimb_intl_option::Resume),
    Locales(Target, jillclimb_locale_request::Resume),
    Options(Request, jillclimb_intl_option::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Comparison {
    Method,
    Bound(Options),
}

#[derive(Clone, Copy, Debug)]
enum Target {
    Construct(ObjectId),
    Compare([Value; 2]),
}

#[derive(Clone, Copy, Debug)]
struct Request {
    target: Target,
    source: jillclimb_intl_option::Options,
    options: Options,
    fields: &'static [(Field, &'static str, Kind)],
}

#[derive(Clone, Copy, Debug)]
enum Field {
    Usage,
    Matcher,
    Collation,
    Numeric,
    CaseFirst,
    Sensitivity,
    Punctuation,
}

struct Context<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    call: Call<'a>,
}

impl<H: HeapHost> Context<'_, H> {
    async fn strings(
        &mut self,
        mode: Comparison,
        mut first: Option<Value>,
        mut pending: Option<(jillclimb_intl_option::Resume, Value)>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>> {
        loop {
            let step = if let Some((next, value)) = pending.take() {
                pin!(jillclimb_intl_option::resume(
                    self.host,
                    self.budget,
                    self.heap,
                    next,
                    Ok(value)
                ))
                .await?
            } else {
                let input = match (mode, first) {
                    (Comparison::Method, None) => self.call.receiver,
                    (Comparison::Method, Some(_)) | (Comparison::Bound(_), None) => {
                        self.call.arg(0)
                    }
                    (Comparison::Bound(_), Some(_)) => self.call.arg(1),
                };
                pin!(jillclimb_intl_option::convert(
                    self.host,
                    self.budget,
                    self.heap,
                    input,
                    Kind::String
                ))
                .await?
            };
            let operand = match step {
                jillclimb_intl_option::Step::Ready(input) => input.ok_or(Fault::InvalidState)?,
                jillclimb_intl_option::Step::Invoke(call) => {
                    return Ok(call.map_resume(|next| Resume(Phase::Strings(mode, first, next))));
                }
            };
            let Some(left) = first else {
                first = Some(operand);
                continue;
            };
            let pair = [left, operand];
            return match mode {
                Comparison::Method => pin!(self.select(Target::Compare(pair), None)).await,
                Comparison::Bound(options) => {
                    let result = pin!(self.compare(options, pair)).await?;
                    Ok(CallStep::Complete(BuiltinStep::Return(result)))
                }
            };
        }
    }

    async fn select(
        &mut self,
        target: Target,
        pending: Option<(jillclimb_locale_request::Resume, Value)>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>> {
        let (locales, options) = match target {
            Target::Construct(_) => (self.call.arg(0), self.call.arg(1)),
            Target::Compare(_) => (self.call.arg(1), self.call.arg(2)),
        };
        let step = if let Some((next, value)) = pending {
            pin!(jillclimb_locale_request::resume(
                self.host,
                self.budget,
                self.heap,
                next,
                Ok(value)
            ))
            .await?
        } else {
            pin!(jillclimb_locale_request::begin(
                self.host,
                self.budget,
                self.heap,
                locales,
                jillclimb_locale_request::Goal::Available(
                    jillclimb_locale_list::Available::Collator
                )
            ))
            .await?
        };
        let selected = match step {
            jillclimb_locale_request::Step::Ready(id) => id,
            jillclimb_locale_request::Step::Invoke(call) => {
                return Ok(call.map_resume(|next| Resume(Phase::Locales(target, next))));
            }
        };
        let Some(source) = jillclimb_intl_option::Options::coerce(options) else {
            return Ok(TYPE);
        };
        let options = pin!(self.locale(selected)).await?;
        let request = Request {
            target,
            source,
            options,
            fields: FIELDS,
        };
        pin!(self.configure(request, None)).await
    }

    async fn configure(
        &mut self,
        mut request: Request,
        mut pending: Option<(jillclimb_intl_option::Resume, Value)>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>> {
        while let [(field, name, kind), rest @ ..] = request.fields {
            let step = if let Some((next, value)) = pending.take() {
                pin!(jillclimb_intl_option::resume(
                    self.host,
                    self.budget,
                    self.heap,
                    next,
                    Ok(value)
                ))
                .await?
            } else {
                let mut buffer = [0; "ignorePunctuation".len()];
                let units = buffer.get_mut(..name.len()).ok_or(Fault::InvalidState)?;
                Writer::new(units)
                    .write_str(name)
                    .map_err(|_| Fault::InvalidState)?;
                pin!(
                    request
                        .source
                        .read(self.host, self.budget, self.heap, units, *kind)
                )
                .await?
            };
            match step {
                jillclimb_intl_option::Step::Invoke(call) => {
                    return Ok(call.map_resume(|next| Resume(Phase::Options(request, next))));
                }
                jillclimb_intl_option::Step::Ready(Some(input)) => {
                    if let Err(error) = self.option(&mut request.options, *field, input)? {
                        return Ok(CallStep::Complete(BuiltinStep::Error(error)));
                    }
                }
                jillclimb_intl_option::Step::Ready(None) => {}
            }
            request.fields = rest;
        }
        let options = request.options;
        let result = match request.target {
            Target::Construct(prototype) => {
                pin!(self.heap.reserve(self.host, self.budget, 1, 0)).await?;
                let kind = ObjectKind::Collator {
                    options,
                    bound: None,
                };
                Value::Object(self.heap.create_object(
                    self.host,
                    self.budget,
                    kind,
                    Some(prototype),
                )?)
            }
            Target::Compare(inputs) => pin!(self.compare(options, inputs)).await?,
        };
        Ok(CallStep::Complete(BuiltinStep::Return(result)))
    }

    /// Resolve the selected canonical spelling without retaining its text
    /// or repeating any locale-list getter or conversion.
    async fn locale(&mut self, selected: Option<StringId>) -> Result<Options, Fault<H::Error>> {
        let Some(id) = selected else {
            return Ok(Options::default());
        };
        let host = self.host;
        pin!(jillclimb_locale_list::with_selected(
            host,
            self.budget,
            self.heap,
            Some(id),
            |budget, units| {
                let mut step = || budget.charge(host, Resource::Fuel, 1);
                let tag = LanguageTag::parse(units, &mut step)?.ok_or(Fault::InvalidState)?;
                let locale = jillclimb_intl_available::lookup(units, Locale::parse)
                    .ok_or(Fault::InvalidState)?;
                let mut options = Options::default();
                options.select(Order::sort(locale));
                if let Some(collation) = tag
                    .keyword(Keyword::Collation, &mut step)?
                    .and_then(Collation::parse)
                    && let Some(order) = Order::new(locale, Usage::Locale(collation))
                {
                    options.settings.order = order;
                }
                if let Some(case) = tag
                    .keyword(Keyword::CaseFirst, &mut step)?
                    .and_then(CaseFirst::parse)
                {
                    options.settings.case_first = case;
                    options.retain_case_first = true;
                }
                if let Some(numeric) = tag.keyword(Keyword::Numeric, &mut step)? {
                    if numeric.is_empty() || numeric == b"true".map(u16::from) {
                        options.settings.numeric = true;
                        options.retain_numeric = true;
                    } else if numeric == b"false".map(u16::from) {
                        options.retain_numeric = true;
                    }
                }
                Ok(options)
            }
        ))
        .await?
        .ok_or(Fault::InvalidState)
    }

    fn option(
        &mut self,
        options: &mut Options,
        field: Field,
        value: Value,
    ) -> Result<Result<(), ErrorKind>, Fault<H::Error>> {
        let settings = &mut options.settings;
        match field {
            Field::Numeric => {
                let numeric = to_boolean(self.heap, value)?;
                options.retain_numeric &= numeric == settings.numeric;
                settings.numeric = numeric;
            }
            Field::Punctuation => settings.ignore_punctuation = to_boolean(self.heap, value)?,
            Field::Matcher => {
                if let Err(error) = jillclimb_locale_list::parse_matcher(
                    self.host,
                    self.budget,
                    self.heap,
                    Some(value),
                )? {
                    return Ok(Err(error));
                }
            }
            Field::Usage | Field::Collation | Field::CaseFirst | Field::Sensitivity => {
                let text = Text::new(value)?.ok_or(Fault::InvalidState)?;
                let units = text.units(self.heap.strings()?)?;
                match field {
                    Field::Usage => {
                        if units == b"search".map(u16::from) {
                            let order = Order::search(settings.order.locale());
                            options.select(order);
                        } else if units != b"sort".map(u16::from) {
                            return Ok(Err(ErrorKind::Range));
                        }
                    }
                    Field::Collation => {
                        if !is_well_formed_type(units, || {
                            self.budget.charge(self.host, Resource::Fuel, 1)
                        })? {
                            return Ok(Err(ErrorKind::Range));
                        }
                        if let Some(collation) = Collation::parse(units)
                            && settings.order.usage() != Usage::Search
                            && settings.order.usage() != Usage::Locale(collation)
                            && let Some(order) =
                                Order::new(settings.order.locale(), Usage::SortBy(collation))
                        {
                            settings.order = order;
                        }
                    }
                    Field::CaseFirst => {
                        let Some(case) = CaseFirst::parse(units) else {
                            return Ok(Err(ErrorKind::Range));
                        };
                        options.retain_case_first &= case == settings.case_first;
                        settings.case_first = case;
                    }
                    Field::Sensitivity => {
                        let Some(sensitivity) = Sensitivity::parse(units) else {
                            return Ok(Err(ErrorKind::Range));
                        };
                        settings.sensitivity = sensitivity;
                    }
                    Field::Numeric | Field::Punctuation | Field::Matcher => {
                        return Err(Fault::InvalidState);
                    }
                }
            }
        }
        Ok(Ok(()))
    }

    async fn compare(
        &mut self,
        options: Options,
        [left, right]: [Value; 2],
    ) -> Result<Value, Fault<H::Error>> {
        let left = Text::new(left)?.ok_or(Fault::InvalidState)?;
        let right = Text::new(right)?.ok_or(Fault::InvalidState)?;
        let size = jillclimb_collation::capacity(
            left.units(self.heap.strings()?)?,
            right.units(self.heap.strings()?)?,
            || {
                self.budget
                    .spend(self.host, Resource::Fuel, 1)
                    .map_err(Stop::fault)
            },
        )
        .map_err(Fault::widen)?;
        if size == 0 {
            return Ok(Value::Number(0.0));
        }
        let (mut scratch, mut guard) = pin!(
            self.budget
                .storage(self.host, size, || self.host.string_units(size))
        )
        .await?;
        let output = scratch.as_mut();
        guard.check(self.host)?;
        if output.len() != size {
            return Err(Fault::Capacity);
        }
        let order = jillclimb_collation::compare(
            options.settings,
            left.units(self.heap.strings()?)?,
            right.units(self.heap.strings()?)?,
            output,
            || {
                guard
                    .spend(self.host, Resource::Fuel, 1)
                    .map_err(Stop::fault)
            },
        )
        .map_err(Fault::widen)?;
        drop(scratch);
        guard.check(self.host)?;
        Ok(Value::Number(match order {
            Ordering::Less => -1.0,
            Ordering::Equal => 0.0,
            Ordering::Greater => 1.0,
        }))
    }

    async fn resolved(&mut self, options: Options) -> Result<Value, Fault<H::Error>> {
        let mut buffer = [0; Options::LOCALE_WIDTH];
        let mut writer = Writer::new(&mut buffer);
        options
            .write_locale(&mut writer)
            .map_err(|_| Fault::InvalidState)?;
        let used = Options::LOCALE_WIDTH
            .checked_sub(writer.remaining())
            .ok_or(Fault::InvalidState)?;
        let locale = buffer.get(..used).ok_or(Fault::InvalidState)?;
        let settings = options.settings;
        let fields = [
            ("locale", Data::Units(locale)),
            ("usage", Data::String(settings.order.usage().name())),
            ("sensitivity", Data::String(settings.sensitivity.name())),
            (
                "ignorePunctuation",
                Data::Value(Value::Boolean(settings.ignore_punctuation)),
            ),
            (
                "collation",
                Data::String(settings.order.usage().collation()),
            ),
            ("numeric", Data::Value(Value::Boolean(settings.numeric))),
            ("caseFirst", Data::String(settings.case_first.name())),
        ];
        let mut size = Size::default();
        size.record(fields)?;
        pin!(
            self.heap
                .reserve(self.host, self.budget, size.slots, size.units)
        )
        .await?;
        let mut batch = self.heap.batch();
        let result = jillclimb_intl_record::record(self.host, self.budget, &mut batch, fields)?;
        self.budget.check(self.host)?;
        batch.commit();
        Ok(result)
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    builtin: Builtin,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let mut context = Context {
        host,
        budget,
        heap,
        call,
    };
    if builtin == Builtin::String(StringMethod::LocaleCompare) {
        if matches!(call.receiver, Value::Undefined | Value::Null) {
            return Ok(TYPE);
        }
        return pin!(context.strings(Comparison::Method, None, None)).await;
    }
    let Builtin::Collator(method) = builtin else {
        return Err(Fault::InvalidState);
    };
    match method {
        CollatorMethod::Constructor => {
            let target = if let Some(id) = call.new_target {
                id
            } else {
                context.heap.intrinsic(Intrinsic::Collator)?
            };
            let step = pin!(jillclimb_constructor_prototype::begin(
                host,
                context.budget,
                context.heap,
                target,
                PROTOTYPE
            ))
            .await?;
            match step {
                jillclimb_constructor_prototype::Step::Ready(proto) => {
                    pin!(context.select(Target::Construct(proto), None)).await
                }
                jillclimb_constructor_prototype::Step::Invoke(step) => {
                    Ok(step.map_resume(|()| Resume(Phase::Prototype(target))))
                }
            }
        }
        // The shared Intl list operation owns this method's guest work window.
        CollatorMethod::SupportedLocalesOf => Err(Fault::Unsupported),
        CollatorMethod::Compare | CollatorMethod::ResolvedOptions => {
            let Value::Object(id) = call.receiver else {
                return Ok(TYPE);
            };
            let ObjectKind::Collator { options, .. } = context.heap.kind(id)? else {
                return Ok(TYPE);
            };
            let result = if method == CollatorMethod::Compare {
                Value::Object(
                    pin!(jillclimb_format_object::bound(
                        host,
                        context.budget,
                        context.heap,
                        id
                    ))
                    .await?,
                )
            } else {
                pin!(context.resolved(options)).await?
            };
            Ok(CallStep::Complete(BuiltinStep::Return(result)))
        }
    }
}

/// Invoke the original comparator regardless of the receiver on this call.
pub async fn invoke<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    formatter: ObjectId,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let ObjectKind::Collator { options, .. } = heap.kind(formatter)? else {
        return Err(Fault::InvalidState);
    };
    if call.new_target.is_some() {
        return Ok(TYPE);
    }
    let mut context = Context {
        host,
        budget,
        heap,
        call,
    };
    pin!(context.strings(Comparison::Bound(options), None, None)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    next: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => {
            heap.check_value(thrown)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(thrown)));
        }
    };
    let mut context = Context {
        host,
        budget,
        heap,
        call,
    };
    match next.0 {
        Phase::Prototype(target) => {
            let Some(proto) = jillclimb_constructor_prototype::finish(
                host,
                context.budget,
                context.heap,
                target,
                value,
                PROTOTYPE,
            )?
            else {
                return Ok(TYPE);
            };
            pin!(context.select(Target::Construct(proto), None)).await
        }
        Phase::Strings(mode, first, next) => {
            pin!(context.strings(mode, first, Some((next, value)))).await
        }
        Phase::Locales(target, next) => pin!(context.select(target, Some((next, value)))).await,
        Phase::Options(request, next) => {
            pin!(context.configure(request, Some((next, value)))).await
        }
    }
}
