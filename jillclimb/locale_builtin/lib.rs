//! ECMA-402 Locale construction, accessors and likely-subtag operations.
#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use access::Get;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use canonical_tag::Likely;
use coerce::to_boolean;
use heap::{Heap, HeapHost, ObjectKind, Strings};
use intrinsic::{Intrinsic, LocaleMethod};
use language_tag::{Keyword, LanguageTag};
use locale_options::Settings;
use policy::{Budget, Fault, Host, Resource};
use primitive::Hint;
use value::{ObjectId, StringId, Value};

const TYPE: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// A guest frame owns this continuation across property and conversion
/// callbacks. No references into the heap survive suspension.
#[derive(Debug, Clone, Copy)]
pub struct Resume {
    stage: Stage,
    conversion: Option<primitive::Resume>,
}

impl Resume {
    const fn at(stage: Stage) -> Self {
        Self {
            stage,
            conversion: None,
        }
    }

    const fn getter(self, callee: ObjectId, receiver: ObjectId) -> CallStep<Self> {
        CallStep::Call {
            callee,
            receiver: Value::Object(receiver),
            args: Arguments::None,
            resume: self,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Stage {
    Prototype { tag: Value, options: Value },
    Tag { prototype: ObjectId, options: Value },
    Option(Progress),
}

impl Stage {
    fn needs_string(&self) -> bool {
        match self {
            Self::Prototype { .. } => false,
            Self::Tag { .. } => true,
            Self::Option(p) => !p.settings.numeric(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Progress {
    prototype: ObjectId,
    options: Value,
    settings: Settings,
}

struct Context<'a, H>
where
    H: HeapHost,
{
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
}

impl<H> Context<'_, H>
where
    H: HeapHost,
{
    async fn advance(
        &mut self,
        mut waiting: Resume,
        mut value: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>> {
        loop {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            let converted = waiting.conversion.is_some()
                || matches!(value, Value::Object(_)) && waiting.stage.needs_string();
            if converted {
                let step = if let Some(inner) = waiting.conversion.take() {
                    pin!(primitive::resume(
                        self.host,
                        self.budget,
                        self.heap,
                        inner,
                        Ok(value)
                    ))
                    .await?
                } else {
                    pin!(primitive::begin(
                        self.host,
                        self.budget,
                        self.heap,
                        value,
                        Hint::String
                    ))
                    .await?
                };
                if let CallStep::Complete(BuiltinStep::Return(v)) = step {
                    value = v;
                } else {
                    return Ok(step.map_resume(|inner| Resume {
                        stage: waiting.stage,
                        conversion: Some(inner),
                    }));
                }
            }

            let mut progress = match waiting.stage {
                Stage::Prototype { tag, options } => {
                    let prototype = if let Value::Object(id) = value {
                        id
                    } else {
                        self.heap.intrinsic(Intrinsic::LocalePrototype)?
                    };
                    value = match tag {
                        Value::String(_) => tag,
                        Value::Object(id) => {
                            if let ObjectKind::Locale(name) = self.heap.kind(id)? {
                                Value::String(name)
                            } else {
                                tag
                            }
                        }
                        Value::Number(_)
                        | Value::Boolean(_)
                        | Value::Null
                        | Value::Undefined
                        | Value::Symbol(_)
                        | Value::BigInt(_) => return Ok(CallStep::Complete(TYPE)),
                    };
                    waiting = Resume::at(Stage::Tag { prototype, options });
                    continue;
                }
                Stage::Tag { prototype, options } => {
                    if matches!(options, Value::Null) {
                        return Ok(CallStep::Complete(TYPE));
                    }
                    let settings =
                        match Settings::new(self.host, self.budget, self.heap.strings()?, value)? {
                            Ok(settings) => settings,
                            Err(error) => return Ok(CallStep::Complete(BuiltinStep::Error(error))),
                        };
                    if matches!(options, Value::Undefined) {
                        let result = pin!(self.create(prototype, Source::New(&settings))).await?;
                        return Ok(CallStep::Complete(result));
                    }
                    Progress {
                        prototype,
                        options,
                        settings,
                    }
                }
                Stage::Option(mut progress) => {
                    let supplied = if !converted && matches!(value, Value::Undefined) {
                        None
                    } else if progress.settings.numeric() {
                        Some(Value::Boolean(to_boolean(self.heap, value)?))
                    } else {
                        Some(value)
                    };
                    if let Err(error) = progress.settings.accept(
                        self.host,
                        self.budget,
                        self.heap.strings()?,
                        supplied,
                    )? {
                        return Ok(CallStep::Complete(BuiltinStep::Error(error)));
                    }
                    progress
                }
            };
            let Some(name) = progress.settings.name() else {
                let result =
                    pin!(self.create(progress.prototype, Source::New(&progress.settings))).await?;
                return Ok(CallStep::Complete(result));
            };
            let property = pin!(self.get(progress.options, name)).await?;
            match property {
                Get::Getter(callee) => {
                    // Only a getter can observe the options wrapper. Retain
                    // that exact receiver, including any later mutations.
                    let receiver = pin!(to_object::to_object(
                        self.host,
                        self.budget,
                        self.heap,
                        progress.options
                    ))
                    .await?
                    .ok_or(Fault::InvalidState)?;
                    progress.options = Value::Object(receiver);
                    return Ok(Resume::at(Stage::Option(progress)).getter(callee, receiver));
                }
                Get::Value(v) => value = v,
            }
            waiting = Resume::at(Stage::Option(progress));
        }
    }

    async fn get(&mut self, options: Value, name: &str) -> Result<Get, Fault<H::Error>> {
        // All option keys are fixed ASCII names in the specification.
        let mut units = [0; 16];
        let target = units.get_mut(..name.len()).ok_or(Fault::InvalidState)?;
        for (unit, byte) in target.iter_mut().zip(name.bytes()) {
            *unit = u16::from(byte);
        }
        pin!(access::named_v(
            self.host,
            self.budget,
            self.heap,
            options,
            target
        ))
        .await?
        .ok_or(Fault::InvalidState)
    }

    async fn create(
        &mut self,
        prototype: ObjectId,
        source: Source<'_>,
    ) -> Result<BuiltinStep, Fault<H::Error>> {
        let host = self.host;
        let n = source.write(host, self.budget, self.heap.strings()?, None)?;
        pin!(self.heap.reserve(host, self.budget, 2, n)).await?;
        let mut batch = self.heap.batch();
        let tag = batch.create_string(host, self.budget, n, |strings, dest, budget| {
            source.write(host, budget, strings, Some(dest))
        })?;
        let object =
            batch.create_object(host, self.budget, ObjectKind::Locale(tag), Some(prototype))?;
        self.budget.check(host)?;
        batch.commit();
        Ok(BuiltinStep::Return(Value::Object(object)))
    }

    async fn method(
        &mut self,
        method: LocaleMethod,
        tag: StringId,
    ) -> Result<BuiltinStep, Fault<H::Error>> {
        let field = match method {
            LocaleMethod::Constructor => return Err(Fault::InvalidState),
            LocaleMethod::ToString => return Ok(BuiltinStep::Return(Value::String(tag))),
            LocaleMethod::Maximize | LocaleMethod::Minimize => {
                let form = if method == LocaleMethod::Maximize {
                    Likely::Maximize
                } else {
                    Likely::Minimize
                };
                let prototype = self.heap.intrinsic(Intrinsic::LocalePrototype)?;
                return pin!(self.create(prototype, Source::Likely(tag, form))).await;
            }
            LocaleMethod::BaseName => Field::BaseName,
            LocaleMethod::Language => Field::Language,
            LocaleMethod::Region => Field::Region,
            LocaleMethod::Script => Field::Script,
            LocaleMethod::Variants => Field::Variants,
            LocaleMethod::Calendar => Field::Key(Keyword::Calendar),
            LocaleMethod::CaseFirst => Field::Key(Keyword::CaseFirst),
            LocaleMethod::Collation => Field::Key(Keyword::Collation),
            LocaleMethod::FirstDayOfWeek => Field::Key(Keyword::FirstDayOfWeek),
            LocaleMethod::HourCycle => Field::Key(Keyword::HourCycle),
            LocaleMethod::NumberingSystem => Field::Key(Keyword::NumberingSystem),
            LocaleMethod::Numeric => Field::Key(Keyword::Numeric),
            // TODO(anp) Use region data when Locale information is available.
            LocaleMethod::GetCalendars
            | LocaleMethod::GetCollations
            | LocaleMethod::GetHourCycles
            | LocaleMethod::GetNumberingSystems
            | LocaleMethod::GetTimeZones
            | LocaleMethod::GetTextInfo
            | LocaleMethod::GetWeekInfo => return Err(Fault::Unsupported),
        };
        let units = field.get(self.host, self.budget, self.heap.string(tag)?)?;
        if method == LocaleMethod::Numeric {
            return Ok(BuiltinStep::Return(Value::Boolean(matches!(
                units,
                Some([])
            ))));
        }
        let Some(units) = units else {
            return Ok(BuiltinStep::Return(Value::Undefined));
        };
        if let Some(id) = self.heap.find(self.host, self.budget, units)? {
            return Ok(BuiltinStep::Return(Value::String(id)));
        }
        let n = units.len();
        let host = self.host;
        pin!(self.heap.reserve(host, self.budget, 1, n)).await?;
        let mut batch = self.heap.batch();
        let id = batch.create_string(host, self.budget, n, |strings, dest, budget| {
            let raw = strings.get(tag).ok_or(Fault::InvalidState)?;
            let text = field.get(host, budget, raw)?.ok_or(Fault::InvalidState)?;
            heap::copy(host, budget, text, dest)?;
            Ok(text.len())
        })?;
        self.budget.check(host)?;
        batch.commit();
        Ok(BuiltinStep::Return(Value::String(id)))
    }
}

enum Source<'a> {
    New(&'a Settings),
    Likely(StringId, Likely),
}

impl Source<'_> {
    fn write<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        output: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>>
    where
        H: Host,
    {
        match *self {
            Self::New(settings) => settings.write(host, budget, strings, output),
            Self::Likely(id, form) => {
                let mut step = || budget.charge(host, Resource::Fuel, 1);
                let raw = strings.get(id).ok_or(Fault::InvalidState)?;
                let tag = LanguageTag::parse(raw, &mut step)?.ok_or(Fault::InvalidState)?;
                form.apply(tag, output, step).map_err(locale_options::fault)
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Field {
    BaseName,
    Language,
    Script,
    Region,
    Variants,
    Key(Keyword),
}

impl Field {
    fn get<'a, H>(
        self,
        host: &H,
        budget: &mut Budget,
        text: &'a [u16],
    ) -> Result<Option<&'a [u16]>, Fault<H::Error>>
    where
        H: Host,
    {
        let mut step = || budget.charge(host, Resource::Fuel, 1);
        let tag = LanguageTag::parse(text, &mut step)?.ok_or(Fault::InvalidState)?;
        Ok(match self {
            Self::BaseName => {
                let end = text
                    .len()
                    .checked_sub(tag.extensions().len())
                    .ok_or(Fault::InvalidState)?;
                let prefix = text.get(..end).ok_or(Fault::InvalidState)?;
                Some(prefix.strip_suffix(&[0x2d]).unwrap_or(prefix))
            }
            Self::Language => Some(tag.language()),
            Self::Script => tag.script(),
            Self::Region => tag.region(),
            Self::Variants => (!tag.variants().is_empty()).then_some(tag.variants()),
            Self::Key(key) => tag.keyword(key, step)?,
        })
    }
}

/// Run a Locale operation or request a guest invocation.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: LocaleMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let mut context = Context { host, budget, heap };
    if method == LocaleMethod::Constructor {
        let Some(target) = call.new_target else {
            return Ok(CallStep::Complete(TYPE));
        };
        let waiting = Resume::at(Stage::Prototype {
            tag: call.arg(0),
            options: call.arg(1),
        });
        return match access::named(
            host,
            context.budget,
            context.heap,
            target,
            &b"prototype".map(u16::from),
        )? {
            Get::Value(value) => pin!(context.advance(waiting, value)).await,
            Get::Getter(callee) => Ok(waiting.getter(callee, target)),
        };
    }
    if call.new_target.is_some() {
        return Ok(CallStep::Complete(TYPE));
    }
    let Value::Object(receiver) = call.receiver else {
        return Ok(CallStep::Complete(TYPE));
    };
    let ObjectKind::Locale(tag) = context.heap.kind(receiver)? else {
        return Ok(CallStep::Complete(TYPE));
    };
    Ok(CallStep::Complete(pin!(context.method(method, tag)).await?))
}

/// Propagate a guest throw unchanged. A conversion may request another
/// guest call without recursively invoking this function.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    waiting: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(v) => v,
        Err(error) => return Ok(CallStep::Complete(BuiltinStep::Throw(error))),
    };
    heap.check_value(value)?;
    let mut context = Context { host, budget, heap };
    pin!(context.advance(waiting, value)).await
}
