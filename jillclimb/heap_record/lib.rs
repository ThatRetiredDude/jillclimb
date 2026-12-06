//! Logical heap records. Restore derives all internal list links. Only
//! guest object references and slot identities cross the codec boundary.
#![no_std]
#![forbid(unsafe_code)]

use core::num::NonZeroU32;

use buffers::BufferId;
use collator_style::{CaseFirst, Locale, Order, Sensitivity, Usage};
use collection::{CollectionId, CollectionIterator};
use date::Time;
use disposal::{Action, Stack};
use intrinsic::Builtin;
use object_kind::{
    ActiveIterator, ArrayIteration, GeneratorState, JointIterator, JointKind, ObjectKind,
    ProxyKind, ProxySlots, ZipMode,
};
use policy::{Fault, Host};
use private_element::PrivateElement;
use property::{Descriptor, Kind};
use snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use typed_array::{DataView, TypedArray};
use value::{BigIntId, ObjectId, PrivateId, PropertyKey, StringId, SymbolId, Value};

pub use for_in::KeyRole;
pub use private_element::Member as PrivateMember;

const COLLATOR_LOCALE: u8 = 0x80;

// English retains the original kind and style tokens. Only other locales
// carry an intervening canonical name from the number locale codec.
const NAMED_LIST: u8 = 0x80;

/// Indices in a record remain untrusted until the heap checks all references.
pub enum Record {
    Root(Option<u32>),
    BoundArgument(Value),
    RegExpHead(regexp_record::Head),
    RegExpTail(regexp_record::Tail),
    DurationTail([f64; 7]),
    FinalizationCell(ObjectId, weak_cell::Cell),
    JointItem(JointItem),
    String {
        end: u32,
    },
    Symbol(Option<StringId>),
    RegisteredSymbol(StringId),
    Resource {
        root: ObjectId,
        action: Action,
    },
    Private {
        owner: ObjectId,
        name: PrivateId,
        member: PrivateMember,
    },
    Template {
        program: u32,
        target: u32,
        cooked: ObjectId,
    },
    Object {
        kind: ObjectKind,
        prototype: Option<ObjectId>,
        extensible: bool,
    },
    Property {
        owner: ObjectId,
        key: PropertyKey,
        descriptor: Option<Descriptor>,
    },
    ClassField(ClassField),
    ForIn(Option<ObjectId>),
    ForInKey {
        owner: u32,
        name: StringId,
        role: KeyRole,
    },
    /// An empty spread argument list or an earlier list and one captured value.
    Argument(Option<(u32, Value)>),
}

impl Record {
    pub fn write<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        match *self {
            Self::ClassField(field) => {
                out.u8(12)?;
                out.u32(field.class.index())?;
                write_key(out, field.key)?;
                out.u32(field.initializer.index())
            }
            Self::Argument(item) => {
                out.u8(13)?;
                out.flag(item.is_some())?;
                if let Some((previous, value)) = item {
                    out.u32(previous)?;
                    out.value(value)?;
                }
                Ok(())
            }
            Self::ForIn(object) => {
                out.u8(10)?;
                write_index(out, object.map(ObjectId::index))
            }
            Self::ForInKey { owner, name, role } => {
                out.u8(9)?;
                out.u32(owner)?;
                out.u32(name.index())?;
                out.u8(match role {
                    KeyRole::Consumed => 0,
                    KeyRole::Pending => 1,
                    KeyRole::Visited => 2,
                })
            }
            Self::Root(id) => {
                out.u8(0)?;
                write_index(out, id)
            }
            Self::FinalizationCell(owner, cell) => {
                out.u8(25)?;
                out.u32(owner.index())?;
                cell.write(out)
            }
            Self::BoundArgument(value) => {
                out.u8(7)?;
                out.value(value)
            }
            Self::RegExpHead(head) => {
                out.u8(104)?;
                head.write(out)
            }
            Self::RegExpTail(tail) => {
                out.u8(105)?;
                tail.write(out)
            }
            Self::DurationTail(fields) => {
                out.u8(20)?;
                for n in fields {
                    out.u64(n.to_bits())?;
                }
                Ok(())
            }
            Self::JointItem(item) => {
                out.u8(28)?;
                out.u32(item.object.index())?;
                write_index(out, item.method.map(ObjectId::index))?;
                out.flag(item.done)?;
                out.flag(item.key.is_some())?;
                if let Some(key) = item.key {
                    write_key(out, key)?;
                }
                out.value(item.padding)
            }
            Self::String { end } => {
                out.u8(1)?;
                out.u32(end)
            }
            Self::Symbol(description) => {
                out.u8(2)?;
                write_index(out, description.map(StringId::index))
            }
            Self::RegisteredSymbol(name) => {
                out.u8(3)?;
                out.u32(name.index())
            }
            Self::Resource { root, action } => {
                out.u8(18)?;
                out.u32(root.index())?;
                action.write(out)
            }
            Self::Private {
                owner,
                name,
                member,
            } => {
                out.u8(15)?;
                out.u32(owner.index())?;
                out.u32(name.index())?;
                let definition = matches!(member, PrivateMember::Definition(_));
                match member {
                    PrivateMember::Own(PrivateElement::Field(value)) => {
                        out.u8(0)?;
                        out.value(value)
                    }
                    PrivateMember::Own(PrivateElement::Method(function))
                    | PrivateMember::Definition(PrivateElement::Method(function)) => {
                        out.u8(if definition { 3 } else { 1 })?;
                        out.u32(function.index())
                    }
                    PrivateMember::Own(PrivateElement::Accessor { get, set })
                    | PrivateMember::Definition(PrivateElement::Accessor { get, set }) => {
                        out.u8(if definition { 4 } else { 2 })?;
                        write_index(out, get.map(ObjectId::index))?;
                        write_index(out, set.map(ObjectId::index))
                    }
                    PrivateMember::Instance(origin) => {
                        out.u8(5)?;
                        out.u32(origin.get())
                    }
                    PrivateMember::Definition(PrivateElement::Field(_)) => {
                        Err(SnapshotError::Invalid)
                    }
                }
            }
            Self::Template {
                program,
                target,
                cooked,
            } => {
                out.u8(8)?;
                out.u32(program)?;
                out.u32(target)?;
                out.u32(cooked.index())
            }
            Self::Object {
                kind,
                prototype,
                extensible,
            } => {
                out.u8(4)?;
                out.flag(extensible)?;
                write_index(out, prototype.map(ObjectId::index))?;
                write_kind(out, kind)
            }
            Self::Property {
                owner,
                key,
                descriptor,
            } => {
                out.u8(5)?;
                out.u32(owner.index())?;
                write_key(out, key)?;
                out.flag(descriptor.is_some())?;
                if let Some(d) = descriptor {
                    out.flag(d.configurable)?;
                    out.flag(d.enumerable)?;
                    match d.kind {
                        Kind::Data { value, writable } => {
                            out.u8(0)?;
                            out.flag(writable)?;
                            out.value(value)?;
                        }
                        Kind::Accessor { get, set } => {
                            out.u8(1)?;
                            write_index(out, get.map(ObjectId::index))?;
                            write_index(out, set.map(ObjectId::index))?;
                        }
                    }
                }
                Ok(())
            }
        }
    }

    pub fn read<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        match input.u8()? {
            12 => Ok(Self::ClassField(ClassField {
                class: ObjectId::new(input.u32()?),
                key: read_key(input)?,
                initializer: ObjectId::new(input.u32()?),
            })),
            13 => {
                let item = if input.flag()? {
                    Some((input.u32()?, input.value()?))
                } else {
                    None
                };
                Ok(Self::Argument(item))
            }
            10 => Ok(Self::ForIn(read_index(input)?.map(ObjectId::new))),
            9 => Ok(Self::ForInKey {
                owner: input.u32()?,
                name: StringId::new(input.u32()?),
                role: match input.u8()? {
                    0 => KeyRole::Consumed,
                    1 => KeyRole::Pending,
                    2 => KeyRole::Visited,
                    _ => return Err(SnapshotError::Invalid),
                },
            }),
            0 => Ok(Self::Root(read_index(input)?)),
            7 => Ok(Self::BoundArgument(input.value()?)),
            104 => Ok(Self::RegExpHead(regexp_record::Head::read(input)?)),
            105 => Ok(Self::RegExpTail(regexp_record::Tail::read(input)?)),
            20 => Ok(Self::DurationTail(duration_fields(input)?)),
            25 => Ok(Self::FinalizationCell(
                ObjectId::new(input.u32()?),
                weak_cell::Cell::read(input)?,
            )),
            28 => Ok(Self::JointItem(JointItem {
                object: ObjectId::new(input.u32()?),
                method: read_index(input)?.map(ObjectId::new),
                done: input.flag()?,
                key: if input.flag()? {
                    Some(read_key(input)?)
                } else {
                    None
                },
                padding: input.value()?,
            })),
            1 => Ok(Self::String { end: input.u32()? }),
            2 => Ok(Self::Symbol(read_index(input)?.map(StringId::new))),
            3 => Ok(Self::RegisteredSymbol(StringId::new(input.u32()?))),
            18 => Ok(Self::Resource {
                root: ObjectId::new(input.u32()?),
                action: Action::read(input)?,
            }),
            15 => Ok(Self::Private {
                owner: ObjectId::new(input.u32()?),
                name: PrivateId::new(input.u32()?).ok_or(SnapshotError::Invalid)?,
                member: match input.u8()? {
                    0 => PrivateMember::Own(PrivateElement::Field(input.value()?)),
                    tag @ 1..=4 => {
                        let element = if matches!(tag, 1 | 3) {
                            PrivateElement::Method(ObjectId::new(input.u32()?))
                        } else {
                            PrivateElement::Accessor {
                                get: read_index(input)?.map(ObjectId::new),
                                set: read_index(input)?.map(ObjectId::new),
                            }
                        };
                        if matches!(tag, 3 | 4) {
                            PrivateMember::Definition(element)
                        } else {
                            PrivateMember::Own(element)
                        }
                    }
                    5 => PrivateMember::Instance(
                        NonZeroU32::new(input.u32()?).ok_or(SnapshotError::Invalid)?,
                    ),
                    _ => return Err(SnapshotError::Invalid),
                },
            }),
            8 => Ok(Self::Template {
                program: input.u32()?,
                target: input.u32()?,
                cooked: ObjectId::new(input.u32()?),
            }),
            4 => Ok(Self::Object {
                extensible: input.flag()?,
                prototype: read_index(input)?.map(ObjectId::new),
                kind: read_kind(input)?,
            }),
            5 => {
                let owner = ObjectId::new(input.u32()?);
                let key = read_key(input)?;
                let descriptor = if input.flag()? {
                    let configurable = input.flag()?;
                    let enumerable = input.flag()?;
                    let kind = match input.u8()? {
                        0 => Kind::Data {
                            writable: input.flag()?,
                            value: input.value()?,
                        },
                        1 => Kind::Accessor {
                            get: read_index(input)?.map(ObjectId::new),
                            set: read_index(input)?.map(ObjectId::new),
                        },
                        _ => return Err(SnapshotError::Invalid),
                    };
                    Some(Descriptor {
                        configurable,
                        enumerable,
                        kind,
                    })
                } else {
                    None
                };
                Ok(Self::Property {
                    owner,
                    key,
                    descriptor,
                })
            }
            _ => Err(SnapshotError::Invalid),
        }
    }
}

/// One instance field. The evaluated key and initializer are private
/// to this class definition and never appear among its own property keys.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClassField {
    pub class: ObjectId,
    pub key: PropertyKey,
    pub initializer: ObjectId,
}

/// An iterable and its opening method for concat, or an opened
/// iterator and its captured next method for zip.
#[derive(Clone, Copy, Debug)]
pub struct JointItem {
    pub object: ObjectId,
    pub method: Option<ObjectId>,
    pub key: Option<PropertyKey>,
    pub padding: Value,
    pub done: bool,
}

fn write_index<H, W>(
    out: &mut Encoder<'_, H, W>,
    index: Option<u32>,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    out.flag(index.is_some())?;
    if let Some(index) = index {
        out.u32(index)?;
    }
    Ok(())
}

fn read_index<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<Option<u32>, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    if input.flag()? {
        Ok(Some(input.u32()?))
    } else {
        Ok(None)
    }
}

// Sharing the tagged word prefix avoids accumulating fallible write
// temporaries for each object brand in the dispatch frame.
fn write_words<H, W, const N: usize>(
    out: &mut Encoder<'_, H, W>,
    tag: u8,
    words: [u32; N],
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    out.u8(tag)?;
    for word in words {
        out.u32(word)?;
    }
    Ok(())
}

fn write_proxy<H, W>(
    out: &mut Encoder<'_, H, W>,
    kind: ProxyKind,
    slots: Option<ProxySlots>,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    out.u8(match kind {
        ProxyKind::Object => 0,
        ProxyKind::Function => 1,
        ProxyKind::Constructor => 2,
    })?;
    out.flag(slots.is_some())?;
    if let Some(slots) = slots {
        out.u32(slots.target.index())?;
        out.u32(slots.handler.index())?;
    }
    Ok(())
}

fn write_collator<H, W>(
    out: &mut Encoder<'_, H, W>,
    options: collator_style::Options,
    bound: Option<ObjectId>,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    write_index(out, bound.map(ObjectId::index))?;
    let settings = options.settings;
    let usage = settings.order.usage().tag();
    let locale = settings.order.locale();
    if locale == Locale::English {
        out.u8(usage)?;
    } else {
        out.u8(COLLATOR_LOCALE | usage)?;
        out.u8(locale.tag())?;
    }
    out.u8(settings.sensitivity.tag())?;
    out.flag(settings.ignore_punctuation)?;
    out.flag(settings.numeric)?;
    out.u8(settings.case_first.tag())?;
    out.flag(options.retain_case_first)?;
    out.flag(options.retain_numeric)
}

fn read_collator<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<ObjectKind, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let bound = read_index(input)?.map(ObjectId::new);
    let tag = input.u8()?;
    let usage = Usage::from_tag(tag & !COLLATOR_LOCALE).ok_or(SnapshotError::Invalid)?;
    let locale = if tag & COLLATOR_LOCALE == 0 {
        Locale::English
    } else {
        let locale = Locale::from_tag(input.u8()?).ok_or(SnapshotError::Invalid)?;
        if locale == Locale::English {
            return Err(SnapshotError::Invalid);
        }
        locale
    };
    let options = collator_style::Options {
        settings: collator_style::Settings {
            order: Order::new(locale, usage).ok_or(SnapshotError::Invalid)?,
            sensitivity: Sensitivity::from_tag(input.u8()?).ok_or(SnapshotError::Invalid)?,
            ignore_punctuation: input.flag()?,
            numeric: input.flag()?,
            case_first: CaseFirst::from_tag(input.u8()?).ok_or(SnapshotError::Invalid)?,
        },
        retain_case_first: input.flag()?,
        retain_numeric: input.flag()?,
    };
    Ok(ObjectKind::Collator { options, bound })
}

fn write_kind<H, W>(
    out: &mut Encoder<'_, H, W>,
    kind: ObjectKind,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    match kind {
        ObjectKind::Ordinary => out.u8(0),
        ObjectKind::Error => out.u8(1),
        // Function identity is guest state. The selector is host authority.
        ObjectKind::HostFunction(_) => out.u8(11),
        ObjectKind::HtmlDda(_) => out.u8(48),
        ObjectKind::Builtin(builtin) => write_words(out, 2, [builtin.id()]),
        ObjectKind::Array { length, writable } => {
            write_words(out, 3, [length])?;
            out.flag(writable)
        }
        ObjectKind::BoundFunction { target, count } => {
            write_words(out, 13, [target.index(), count])
        }
        ObjectKind::Proxy { kind, slots } => {
            out.u8(82)?;
            write_proxy(out, kind, slots)
        }
        ObjectKind::ProxyRevoker(proxy) => {
            out.u8(83)?;
            write_index(out, proxy.map(ObjectId::index))
        }
        ObjectKind::Boolean(b) => {
            out.u8(4)?;
            out.flag(b)
        }
        ObjectKind::Number(n) => {
            out.u8(5)?;
            out.u64(n.to_bits())
        }
        ObjectKind::Temporal(value) => {
            out.u8(80)?;
            temporal_record::write(out, value)
        }
        ObjectKind::DurationFormat(options) => {
            out.u8(77)?;
            duration_record::write(out, options)
        }
        ObjectKind::Duration(head) => {
            out.u8(81)?;
            for n in head {
                out.u64(n.to_bits())?;
            }
            Ok(())
        }
        ObjectKind::Date(n) => {
            out.u8(6)?;
            out.u64(n.to_bits())
        }
        ObjectKind::DisposableStack(stack) => {
            out.u8(46)?;
            stack.write(out)
        }
        ObjectKind::String(id) => write_words(out, 7, [id.index()]),
        ObjectKind::Locale(id) => write_words(out, 23, [id.index()]),
        ObjectKind::DisplayNames(settings) => {
            out.u8(73)?;
            out.u8(settings.token())
        }
        ObjectKind::DateTimeFormat {
            locale,
            options,
            bound,
        } => {
            write_words(out, 24, [locale.index()])?;
            write_index(out, bound.map(ObjectId::index))?;
            date_record::write(out, options)
        }
        ObjectKind::Collator { options, bound } => {
            out.u8(52)?;
            write_collator(out, options, bound)
        }
        ObjectKind::ListFormat(format) => {
            out.u8(78)?;
            if format.locale() == list_style::Locale::English {
                out.u8(format.kind().tag())?;
            } else {
                out.u8(NAMED_LIST | format.kind().tag())?;
                number_record::write_number_locale(out, format.locale())?;
            }
            out.u8(format.style().tag())
        }
        ObjectKind::RelativeTimeFormat(options) => {
            out.u8(79)?;
            relative_record::write(out, options)
        }
        ObjectKind::FormatFunction(formatter) => write_words(out, 25, [formatter.index()]),
        ObjectKind::NumberFormat {
            locale,
            options,
            bound,
        } => {
            write_words(out, 26, [locale.index()])?;
            write_index(out, bound.map(ObjectId::index))?;
            number_record::write(out, options)
        }
        ObjectKind::PluralRules(options) => {
            out.u8(74)?;
            number_record::write_plural(out, options)
        }
        ObjectKind::Symbol(id) => write_words(out, 8, [id.index()]),
        ObjectKind::StringIterator { string, index } => {
            write_words(out, 9, [string.index()])?;
            out.size(index)
        }
        ObjectKind::AsyncFromSync { iterator, next }
        | ObjectKind::WrappedIterator { iterator, next } => {
            let tag = if matches!(kind, ObjectKind::AsyncFromSync { .. }) {
                61
            } else {
                70
            };
            write_words(out, tag, [iterator.index()])?;
            write_index(out, next.map(ObjectId::index))
        }
        ObjectKind::IteratorHelper(state) => {
            out.u8(71)?;
            state.write(out)
        }
        ObjectKind::IteratorUnwrap(done) => {
            out.u8(62)?;
            out.flag(done)
        }
        ObjectKind::IteratorReject(iterator) => write_words(out, 63, [iterator.index()]),
        ObjectKind::JointIterator(joint) => {
            out.u8(72)?;
            write_joint(out, joint)
        }
        ObjectKind::ArrayIterator { array, index, kind } => {
            out.u8(10)?;
            write_index(out, array.map(ObjectId::index))?;
            out.size(index)?;
            out.u8(match kind {
                ArrayIteration::Key => 0,
                ArrayIteration::Value => 1,
                ArrayIteration::Entry => 2,
            })
        }
        ObjectKind::Function {
            program,
            function,
            environment,
            home,
        } => {
            if let Some(home) = home {
                write_words(out, 45, [program, function, environment, home.index()])
            } else {
                write_words(out, 12, [program, function, environment])
            }
        }
        ObjectKind::Promise(promise) => {
            out.u8(14)?;
            promise.write_snapshot(out)
        }
        ObjectKind::PromiseFunction(function) => {
            out.u8(15)?;
            function.write_snapshot(out)
        }
        ObjectKind::BigInt(id) => write_words(out, 16, [id.index()]),
        ObjectKind::RegExp {
            source,
            flags,
            legacy,
        } => {
            let tag = if legacy { 17 } else { 104 };
            write_words(out, tag, [source.index(), flags.index()])
        }
        ObjectKind::RegExpStringIterator {
            regexp,
            input,
            global,
            unicode,
            done,
        } => {
            write_words(out, 35, [regexp.index(), input.index()])?;
            out.flag(global)?;
            out.flag(unicode)?;
            out.flag(done)
        }
        ObjectKind::Segmenter {
            granularity,
            locale,
        } => write_words(out, 18, [granularity.index(), locale.index()]),
        ObjectKind::Segments { segmenter, input } => {
            write_words(out, 19, [segmenter.index(), input.index()])
        }
        ObjectKind::SegmentIterator { segments, index } => {
            write_words(out, 20, [segments.index()])?;
            out.size(index)
        }
        ObjectKind::RawJson => out.u8(21),
        ObjectKind::ArrayBuffer(id) => write_words(out, 31, [id.index()]),
        ObjectKind::TypedArray { buffer, view } => {
            write_words(out, 32, [buffer.index()])?;
            view.write_snapshot(out)
        }
        ObjectKind::DataView { buffer, view } => {
            write_words(out, 33, [buffer.index()])?;
            view.write_snapshot(out)
        }
        ObjectKind::WeakRef(target) => {
            out.u8(53)?;
            out.value(target.value())
        }
        ObjectKind::FinalizationRegistry { cleanup, .. } => write_words(out, 54, [cleanup.index()]),
        ObjectKind::Collection(id) => {
            out.u8(36)?;
            id.write_snapshot(out)
        }
        ObjectKind::CollectionIterator(cursor) => {
            out.u8(37)?;
            cursor.write_snapshot(out)
        }
        ObjectKind::Generator(state) => {
            let tag = generator_tag(state).ok_or(Fault::InvalidState)?;
            out.u8(40)?;
            out.u8(tag)
        }
        // TODO(anp) Add these brands when the corresponding store or
        // internal-slot validator is available.
        ObjectKind::ModuleNamespace { .. }
        | ObjectKind::Arguments { .. }
        | ObjectKind::AsyncGenerator(_)
        | ObjectKind::Await { .. } => Err(Fault::Unsupported.into()),
    }
}

fn read_kind<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<ObjectKind, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let kind = match input.u8()? {
        0 => ObjectKind::Ordinary,
        1 => ObjectKind::Error,
        11 => ObjectKind::HostFunction(None),
        48 => ObjectKind::HtmlDda(None),
        2 => ObjectKind::Builtin(Builtin::from_id(input.u32()?).ok_or(SnapshotError::Invalid)?),
        3 => ObjectKind::Array {
            length: input.u32()?,
            writable: input.flag()?,
        },
        13 => ObjectKind::BoundFunction {
            target: ObjectId::new(input.u32()?),
            count: input.u32()?,
        },
        82 => ObjectKind::Proxy {
            kind: match input.u8()? {
                0 => ProxyKind::Object,
                1 => ProxyKind::Function,
                2 => ProxyKind::Constructor,
                _ => return Err(SnapshotError::Invalid),
            },
            slots: if input.flag()? {
                Some(ProxySlots {
                    target: ObjectId::new(input.u32()?),
                    handler: ObjectId::new(input.u32()?),
                })
            } else {
                None
            },
        },
        83 => ObjectKind::ProxyRevoker(read_index(input)?.map(ObjectId::new)),
        4 => ObjectKind::Boolean(input.flag()?),
        5 => ObjectKind::Number(f64::from_bits(input.u64()?)),
        6 => {
            let bits = input.u64()?;
            let n = f64::from_bits(bits);
            if !n.is_nan() && Time::clip(n).is_none_or(|t| t.number().to_bits() != bits) {
                return Err(SnapshotError::Invalid);
            }
            ObjectKind::Date(n)
        }
        46 => ObjectKind::DisposableStack(Stack::read(input)?),
        80 => ObjectKind::Temporal(temporal_record::read(input)?),
        77 => ObjectKind::DurationFormat(duration_record::read(input)?),
        81 => ObjectKind::Duration(duration_fields(input)?),
        7 => ObjectKind::String(StringId::new(input.u32()?)),
        73 => ObjectKind::DisplayNames(
            display_style::Settings::from_token(input.u8()?).ok_or(SnapshotError::Invalid)?,
        ),
        23 => ObjectKind::Locale(StringId::new(input.u32()?)),
        24 => ObjectKind::DateTimeFormat {
            locale: StringId::new(input.u32()?),
            bound: read_index(input)?.map(ObjectId::new),
            options: date_record::read(input)?,
        },
        52 => read_collator(input)?,
        78 => {
            let tag = input.u8()?;
            let kind =
                list_style::Type::from_tag(tag & !NAMED_LIST).ok_or(SnapshotError::Invalid)?;
            let locale = if tag & NAMED_LIST == 0 {
                list_style::Locale::English
            } else {
                let locale = number_record::read_number_locale(input)?;
                if locale == list_style::Locale::English {
                    return Err(SnapshotError::Invalid);
                }
                locale
            };
            let style = list_style::Style::from_tag(input.u8()?).ok_or(SnapshotError::Invalid)?;
            ObjectKind::ListFormat(list_style::Format::new(kind, style).with_locale(locale))
        }
        79 => ObjectKind::RelativeTimeFormat(relative_record::read(input)?),
        25 => ObjectKind::FormatFunction(ObjectId::new(input.u32()?)),
        26 => ObjectKind::NumberFormat {
            locale: StringId::new(input.u32()?),
            bound: read_index(input)?.map(ObjectId::new),
            options: number_record::read(input)?,
        },
        74 => ObjectKind::PluralRules(number_record::read_plural(input)?),
        8 => ObjectKind::Symbol(SymbolId::new(input.u32()?)),
        9 => ObjectKind::StringIterator {
            string: StringId::new(input.u32()?),
            index: input.size()?,
        },
        tag @ (61 | 70) => {
            let iterator = ObjectId::new(input.u32()?);
            let next = read_index(input)?.map(ObjectId::new);
            if tag == 61 {
                ObjectKind::AsyncFromSync { iterator, next }
            } else {
                ObjectKind::WrappedIterator { iterator, next }
            }
        }
        71 => ObjectKind::IteratorHelper(iterator_state::State::read(input)?),
        62 => ObjectKind::IteratorUnwrap(input.flag()?),
        63 => ObjectKind::IteratorReject(ObjectId::new(input.u32()?)),
        72 => ObjectKind::JointIterator(read_joint(input)?),
        10 => {
            let array = read_index(input)?.map(ObjectId::new);
            let index = input.size()?;
            if index > 9_007_199_254_740_991 {
                return Err(SnapshotError::Invalid);
            }
            let kind = match input.u8()? {
                0 => ArrayIteration::Key,
                1 => ArrayIteration::Value,
                2 => ArrayIteration::Entry,
                _ => return Err(SnapshotError::Invalid),
            };
            ObjectKind::ArrayIterator { array, index, kind }
        }
        tag @ (12 | 45) => ObjectKind::Function {
            program: input.u32()?,
            function: input.u32()?,
            environment: input.u32()?,
            home: if tag == 45 {
                Some(ObjectId::new(input.u32()?))
            } else {
                None
            },
        },
        14 => ObjectKind::Promise(jobs::Promise::read_snapshot(input)?),
        15 => ObjectKind::PromiseFunction(jobs::Function::read_snapshot(input)?),
        16 => ObjectKind::BigInt(BigIntId::new(input.u32()?)),
        tag @ (17 | 104) => ObjectKind::RegExp {
            legacy: tag == 17,
            source: StringId::new(input.u32()?),
            flags: StringId::new(input.u32()?),
        },
        35 => ObjectKind::RegExpStringIterator {
            regexp: ObjectId::new(input.u32()?),
            input: StringId::new(input.u32()?),
            global: input.flag()?,
            unicode: input.flag()?,
            done: input.flag()?,
        },
        18 => ObjectKind::Segmenter {
            granularity: StringId::new(input.u32()?),
            locale: StringId::new(input.u32()?),
        },
        19 => ObjectKind::Segments {
            segmenter: ObjectId::new(input.u32()?),
            input: StringId::new(input.u32()?),
        },
        20 => ObjectKind::SegmentIterator {
            segments: ObjectId::new(input.u32()?),
            index: input.size()?,
        },
        21 => ObjectKind::RawJson,
        31 => ObjectKind::ArrayBuffer(BufferId::new(input.u32()?)),
        32 => ObjectKind::TypedArray {
            buffer: ObjectId::new(input.u32()?),
            view: TypedArray::read_snapshot(input)?,
        },
        33 => ObjectKind::DataView {
            buffer: ObjectId::new(input.u32()?),
            view: DataView::read_snapshot(input)?,
        },
        53 => ObjectKind::WeakRef(weak_cell::Target::read(input)?),
        54 => ObjectKind::FinalizationRegistry {
            cleanup: ObjectId::new(input.u32()?),
            last: None,
        },
        36 => ObjectKind::Collection(CollectionId::read_snapshot(input)?),
        37 => ObjectKind::CollectionIterator(CollectionIterator::read_snapshot(input)?),
        40 => ObjectKind::Generator(generator_state(input.u8()?).ok_or(SnapshotError::Invalid)?),
        _ => return Err(SnapshotError::Invalid),
    };
    Ok(kind)
}

// The heap checks combined signs and bounds after joining both records.
fn duration_fields<H, R, const N: usize>(
    input: &mut Decoder<'_, H, R>,
) -> Result<[f64; N], SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let mut fields = [0.0; N];
    for n in &mut fields {
        let bits = input.u64()?;
        if bits == (-0.0f64).to_bits() {
            return Err(SnapshotError::Invalid);
        }
        *n = f64::from_bits(bits);
    }
    Ok(fields)
}

// Generators and joint iterators may be saved only at rest.
const fn generator_tag(state: GeneratorState) -> Option<u8> {
    match state {
        GeneratorState::SuspendedStart => Some(0),
        GeneratorState::SuspendedYield => Some(1),
        GeneratorState::Completed => Some(2),
        GeneratorState::Executing => None,
    }
}

const fn generator_state(tag: u8) -> Option<GeneratorState> {
    match tag {
        0 => Some(GeneratorState::SuspendedStart),
        1 => Some(GeneratorState::SuspendedYield),
        2 => Some(GeneratorState::Completed),
        _ => None,
    }
}

fn write_joint<H, W>(
    out: &mut Encoder<'_, H, W>,
    joint: JointIterator,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    out.u8(generator_tag(joint.state).ok_or(Fault::InvalidState)?)?;
    out.u32(joint.count)?;
    match joint.kind {
        JointKind::Concat(active) => {
            if active.is_some() != (joint.state == GeneratorState::SuspendedYield) {
                return Err(Fault::InvalidState.into());
            }
            out.u8(0)?;
            if let Some(active) = active {
                out.u32(active.index)?;
                out.u32(active.iterator.index())?;
                write_index(out, active.next.map(ObjectId::index))?;
            }
            Ok(())
        }
        JointKind::Zip(mode) | JointKind::Keyed(mode) => {
            out.u8(1)?;
            out.flag(matches!(joint.kind, JointKind::Keyed(_)))?;
            out.u8(match mode {
                ZipMode::Shortest => 0,
                ZipMode::Longest => 1,
                ZipMode::Strict => 2,
            })
        }
    }
}

fn read_joint<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<JointIterator, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let state = generator_state(input.u8()?).ok_or(SnapshotError::Invalid)?;
    let count = input.u32()?;
    let kind = match input.u8()? {
        0 => {
            let active = if state == GeneratorState::SuspendedYield {
                let index = input.u32()?;
                if index >= count {
                    return Err(SnapshotError::Invalid);
                }
                Some(ActiveIterator {
                    index,
                    iterator: ObjectId::new(input.u32()?),
                    next: read_index(input)?.map(ObjectId::new),
                })
            } else {
                None
            };
            JointKind::Concat(active)
        }
        1 => {
            let keyed = input.flag()?;
            let mode = match input.u8()? {
                0 => ZipMode::Shortest,
                1 => ZipMode::Longest,
                2 => ZipMode::Strict,
                _ => return Err(SnapshotError::Invalid),
            };
            if keyed {
                JointKind::Keyed(mode)
            } else {
                JointKind::Zip(mode)
            }
        }
        _ => return Err(SnapshotError::Invalid),
    };
    Ok(JointIterator { state, count, kind })
}

fn write_key<H, W>(
    out: &mut Encoder<'_, H, W>,
    key: PropertyKey,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    match key {
        PropertyKey::String(id) => out.value(Value::String(id)),
        PropertyKey::Symbol(id) => out.value(Value::Symbol(id)),
    }
}

fn read_key<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<PropertyKey, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    match input.value()? {
        Value::String(id) => Ok(PropertyKey::String(id)),
        Value::Symbol(id) => Ok(PropertyKey::Symbol(id)),
        Value::Undefined
        | Value::Null
        | Value::Boolean(_)
        | Value::Number(_)
        | Value::Object(_)
        | Value::BigInt(_) => Err(SnapshotError::Invalid),
    }
}
