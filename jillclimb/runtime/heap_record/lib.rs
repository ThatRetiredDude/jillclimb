//! Logical heap records. Restore derives all internal list links. Only
//! guest object references and slot identities cross the codec boundary.
#![no_std]

use core::num::NonZeroU32;

use jillclimb_buffers::BufferId;
use jillclimb_collator_style::{CaseFirst, Locale, Order, Sensitivity, Usage};
use jillclimb_collection::{CollectionId, CollectionIterator};
use jillclimb_date::Time;
use jillclimb_disposal::{Action, Stack};
use jillclimb_heap_fields::{read_index, write_index};
use jillclimb_intrinsic::Builtin;
use jillclimb_length::Length;
use jillclimb_object_kind::{
    ActiveIterator, ArrayIteration, GeneratorState, JointIterator, JointKind, ObjectKind,
    ProxyKind, ProxySlots, ZipMode,
};
use jillclimb_policy::{Fault, Host};
use jillclimb_property::Descriptor;
use jillclimb_snapshot::{
    Decoder, Encoder, MigrationIssue, Reader, RecordStep, Section, SnapshotAnchor, SnapshotError,
    SnapshotOrigin, SnapshotVersion, Writer,
};
use jillclimb_typed_array::{DataView, TypedArray};
use jillclimb_value::{
    BigIntId, ExportId, ObjectId, PrivateId, PropertyKey, RealmId, StringId, SymbolId, Value,
};

pub use jillclimb_for_in::KeyRole;
pub use jillclimb_private_element::Member as PrivateMember;

// Only the relocated schema encodes a reciprocal private symbol.
const INTL_SYMBOL: u8 = 92;
const STRING: u8 = 1;
const STRING_APPEND: u8 = 106;
const STRING_VIEW: u8 = 107;
const COLLATOR_LOCALE: u8 = 0x80;

// English retains the original kind and style tokens. Only other locales
// carry an intervening canonical name from the number locale codec.
const NAMED_LIST: u8 = 0x80;

// First V11 writer on the original ancestry, 032bf044. The complete
// intrinsic and symbol tables agree by index. The supported slots preserve
// their identity, and an object with tag 4 belongs to the primary realm.
const PRIMARY: RecordStep = RecordStep::new(Section::Heap, 1306);

/// Indices in a record remain untrusted until the heap checks all references.
pub enum Record {
    Root(Option<u32>),
    Realm(NonZeroU32),
    BoundArgument(Value),
    RegExpHead(jillclimb_regexp_record::Head),
    RegExpTail(jillclimb_regexp_record::Tail),
    Export {
        owner: u32,
        value: Option<Value>,
    },
    Namespace {
        owner: ObjectId,
        name: StringId,
        target: jillclimb_namespace::Target,
    },
    DurationTail([f64; 7]),
    FinalizationCell(ObjectId, jillclimb_weak_cell::Cell),
    JointItem(JointItem),
    String {
        end: u32,
    },
    /// Share the start of the preceding physical string.
    StringAppend {
        end: u32,
    },
    /// Reuse published units without advancing the physical cursor.
    StringView {
        start: u32,
        end: u32,
    },
    Symbol(Option<StringId>),
    IntlSymbol {
        owner: ObjectId,
        description: StringId,
    },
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
        realm: RealmId,
        kind: ObjectKind,
        prototype: Option<ObjectId>,
        extensible: bool,
    },
    Property {
        owner: ObjectId,
        key: PropertyKey,
        descriptor: Option<Descriptor>,
    },
    /// A cell always follows its original property. Tag 11 also
    /// reconstructs a live mapping; tag 6 retains only the binding.
    Parameter {
        cell: Parameter,
        attached: bool,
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
    /// Select only the qualified writer with this historical slot layout.
    pub const fn primary_layout(origin: SnapshotOrigin) -> bool {
        let Some(writer) = origin.key() else {
            return false;
        };
        matches!(writer.anchor(), SnapshotAnchor::Original)
            && matches!(writer.version(), SnapshotVersion::V11)
            && writer.ordinal() == PRIMARY.first()
    }

    pub fn write<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        match *self {
            Self::ClassField(field) => field.write(out),
            Self::Argument(item) => write_tagged(out, 13, |out| {
                out.flag(item.is_some())?;
                if let Some((previous, value)) = item {
                    out.u32(previous)?;
                    out.value(value)?;
                }
                Ok(())
            }),
            Self::ForIn(object) => {
                write_tagged(out, 10, |out| write_index(out, object.map(ObjectId::index)))
            }
            Self::ForInKey { owner, name, role } => write_tagged(out, 9, |out| {
                out.u32(owner)?;
                out.u32(name.index())?;
                out.u8(match role {
                    KeyRole::Consumed => 0,
                    KeyRole::Pending => 1,
                    KeyRole::Visited => 2,
                })
            }),
            Self::Realm(scope) => write_words(out, 90, [scope.get()]),
            Self::Export { owner, value } => write_tagged(out, 16, |out| {
                out.u32(owner)?;
                out.flag(value.is_some())?;
                if let Some(value) = value {
                    out.value(value)?;
                }
                Ok(())
            }),
            Self::Namespace {
                owner,
                name,
                target,
            } => write_tagged(out, 17, |out| {
                out.u32(owner.index())?;
                out.u32(name.index())?;
                match target {
                    jillclimb_namespace::Target::Cell(id) => {
                        out.flag(false)?;
                        out.u32(id.index())
                    }
                    jillclimb_namespace::Target::Namespace(id) => {
                        out.flag(true)?;
                        out.u32(id.index())
                    }
                }
            }),
            Self::Root(id) => write_tagged(out, 0, |out| write_index(out, id)),
            Self::FinalizationCell(owner, cell) => write_tagged(out, 25, |out| {
                out.u32(owner.index())?;
                cell.write(out)
            }),
            Self::Parameter { cell, attached } => {
                write_words(
                    out,
                    if attached { 11 } else { 6 },
                    [cell.property, cell.scope],
                )?;
                out.value(cell.value)
            }
            Self::BoundArgument(value) => write_tagged(out, 7, |out| out.value(value)),
            Self::RegExpHead(head) => write_tagged(out, 104, |out| head.write(out)),
            Self::RegExpTail(tail) => write_tagged(out, 105, |out| tail.write(out)),
            Self::DurationTail(fields) => write_tagged(out, 20, |out| {
                for n in fields {
                    out.u64(n.to_bits())?;
                }
                Ok(())
            }),
            Self::JointItem(item) => item.write(out),
            Self::String { end } => write_words(out, STRING, [end]),
            Self::StringAppend { end } => write_words(out, STRING_APPEND, [end]),
            Self::StringView { start, end } => write_words(out, STRING_VIEW, [start, end]),
            Self::IntlSymbol { owner, description } => {
                jillclimb_realm_roots::IntlRoot::at(SnapshotOrigin::live(out.schema()))
                    .appended_symbol()?;
                write_words(out, INTL_SYMBOL, [owner.index(), description.index()])
            }
            Self::Symbol(description) => write_tagged(out, 2, |out| {
                write_index(out, description.map(StringId::index))
            }),
            Self::RegisteredSymbol(name) => write_words(out, 3, [name.index()]),
            Self::Resource { root, action } => write_tagged(out, 18, |out| {
                out.u32(root.index())?;
                action.write(out)
            }),
            Self::Private {
                owner,
                name,
                member,
            } => write_tagged(out, 15, |out| {
                out.u32(owner.index())?;
                out.u32(name.index())?;
                jillclimb_heap_fields::write_member(out, member)
            }),
            Self::Template {
                program,
                target,
                cooked,
            } => write_words(out, 8, [program, target, cooked.index()]),
            Self::Object {
                realm,
                kind,
                prototype,
                extensible,
            } => {
                write_object_header(out, realm, extensible, prototype)?;
                write_kind(out, kind)
            }
            Self::Property {
                owner,
                key,
                descriptor,
            } => write_tagged(out, 5, |out| {
                out.u32(owner.index())?;
                out.value(key.value())?;
                jillclimb_heap_fields::write_descriptor(out, descriptor)
            }),
        }
    }

    pub fn read<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let tag = input.u8()?;
        if tag == INTL_SYMBOL {
            jillclimb_realm_roots::IntlRoot::at(input.origin()).appended_symbol()?;
        }
        if Self::primary_layout(input.origin()) {
            input.work(1)?;
            match tag {
                // Roots, flat strings and symbols, primary objects, descriptors
                // and the original RegExp constructor's two history slots.
                0..=5 | 104 | 105 => {}
                6 | 11 | 16 | 17 | 90 | 91 | STRING_APPEND => {
                    return Err(PRIMARY.error(MigrationIssue::WriterMismatch).into());
                }
                _ => return Err(PRIMARY.error(MigrationIssue::Schema).into()),
            }
        }
        match tag {
            12 => read_as(input, ClassField::read, Self::ClassField),
            13 => Self::read_argument(input),
            10 => read_as(input, read_index, |id| Self::ForIn(id.map(ObjectId::new))),
            9 => Self::read_for_in_key(input),
            90 => read_as(input, read_scope, Self::Realm),
            INTL_SYMBOL => read_pair(input, Decoder::u32, |owner, description| Self::IntlSymbol {
                owner: ObjectId::new(owner),
                description: StringId::new(description),
            }),
            16 => Self::read_export(input),
            17 => Self::read_namespace(input),
            0 => read_as(input, read_index, Self::Root),
            6 | 11 => read_as(input, Parameter::read, |cell| Self::Parameter {
                cell,
                attached: tag == 11,
            }),
            7 => read_as(input, Decoder::value, Self::BoundArgument),
            104 => read_as(input, jillclimb_regexp_record::Head::read, Self::RegExpHead),
            105 => read_as(input, jillclimb_regexp_record::Tail::read, Self::RegExpTail),
            20 => read_as(input, duration_fields, Self::DurationTail),
            25 => read_pair(input, jillclimb_weak_cell::Cell::read, |owner, cell| {
                Self::FinalizationCell(ObjectId::new(owner), cell)
            }),
            28 => read_as(input, JointItem::read, Self::JointItem),
            STRING => read_as(input, Decoder::u32, |end| Self::String { end }),
            STRING_APPEND => read_as(input, Decoder::u32, |end| Self::StringAppend { end }),
            STRING_VIEW if input.origin().writer().is_none() => {
                read_pair(input, Decoder::u32, |start, end| Self::StringView {
                    start,
                    end,
                })
            }
            2 => read_as(input, read_index, |name| {
                Self::Symbol(name.map(StringId::new))
            }),
            3 => read_as(input, Decoder::u32, |name| {
                Self::RegisteredSymbol(StringId::new(name))
            }),
            18 => read_pair(input, Action::read, |root, action| Self::Resource {
                root: ObjectId::new(root),
                action,
            }),
            15 => Self::read_private(input),
            8 => Ok(Self::Template {
                program: input.u32()?,
                target: input.u32()?,
                cooked: ObjectId::new(input.u32()?),
            }),
            4 => Self::read_object(input, RealmId::PRIMARY),
            91 => {
                let realm = RealmId::new(read_scope(input)?.get());
                Self::read_object(input, realm)
            }
            5 => Self::read_property(input),
            _ => Err(SnapshotError::Invalid),
        }
    }

    fn read_export<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        input
            .origin()
            .require_since(Section::Heap, SnapshotVersion::V13)?;
        let owner = input.u32()?;
        let value = if input.flag()? {
            Some(input.value()?)
        } else {
            None
        };
        Ok(Self::Export { owner, value })
    }

    fn read_namespace<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        input
            .origin()
            .require_since(Section::Heap, SnapshotVersion::V13)?;
        let owner = ObjectId::new(input.u32()?);
        let name = StringId::new(input.u32()?);
        let target = if input.flag()? {
            jillclimb_namespace::Target::Namespace(ObjectId::new(input.u32()?))
        } else {
            jillclimb_namespace::Target::Cell(
                ExportId::new(input.u32()?).ok_or(SnapshotError::Invalid)?,
            )
        };
        Ok(Self::Namespace {
            owner,
            name,
            target,
        })
    }

    fn read_object<H, R>(
        input: &mut Decoder<'_, H, R>,
        realm: RealmId,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        Ok(Self::Object {
            realm,
            extensible: input.flag()?,
            prototype: read_index(input)?.map(ObjectId::new),
            kind: read_kind(input)?,
        })
    }

    fn read_property<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        Ok(Self::Property {
            owner: ObjectId::new(input.u32()?),
            key: read_key(input)?,
            descriptor: jillclimb_heap_fields::read_descriptor(input)?,
        })
    }

    fn read_private<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        Ok(Self::Private {
            owner: ObjectId::new(input.u32()?),
            name: PrivateId::new(input.u32()?).ok_or(SnapshotError::Invalid)?,
            member: jillclimb_heap_fields::read_member(input)?,
        })
    }

    fn read_for_in_key<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        Ok(Self::ForInKey {
            owner: input.u32()?,
            name: StringId::new(input.u32()?),
            role: match input.u8()? {
                0 => KeyRole::Consumed,
                1 => KeyRole::Pending,
                2 => KeyRole::Visited,
                _ => return Err(SnapshotError::Invalid),
            },
        })
    }

    fn read_argument<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let item = if input.flag()? {
            Some((input.u32()?, input.value()?))
        } else {
            None
        };
        Ok(Self::Argument(item))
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

impl ClassField {
    fn read<H, R>(input: &mut Decoder<'_, H, R>) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        Ok(Self {
            class: ObjectId::new(input.u32()?),
            key: read_key(input)?,
            initializer: ObjectId::new(input.u32()?),
        })
    }

    fn write<H, W>(
        self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        write_words(out, 12, [self.class.index()])?;
        out.value(self.key.value())?;
        out.u32(self.initializer.index())
    }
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

impl JointItem {
    fn read<H, R>(input: &mut Decoder<'_, H, R>) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        Ok(Self {
            object: ObjectId::new(input.u32()?),
            method: read_index(input)?.map(ObjectId::new),
            done: input.flag()?,
            key: if input.flag()? {
                Some(read_key(input)?)
            } else {
                None
            },
            padding: input.value()?,
        })
    }

    fn write<H, W>(
        self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        write_words(out, 28, [self.object.index()])?;
        write_index(out, self.method.map(ObjectId::index))?;
        out.flag(self.done)?;
        out.flag(self.key.is_some())?;
        if let Some(key) = self.key {
            out.value(key.value())?;
        }
        out.value(self.padding)
    }
}

/// The original scope and index survive detachment and deletion.
#[derive(Clone, Copy)]
pub struct Parameter {
    pub property: u32,
    pub scope: u32,
    pub value: Value,
}

impl Parameter {
    fn read<H, R>(input: &mut Decoder<'_, H, R>) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        Ok(Self {
            property: input.u32()?,
            scope: input.u32()?,
            value: input.value()?,
        })
    }
}

#[derive(Clone, Copy)]
enum Formatter {
    Date,
    Number,
}

fn read_scope<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<NonZeroU32, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    NonZeroU32::new(input.u32()?).ok_or(SnapshotError::Invalid)
}

fn write_object_header<H, W>(
    out: &mut Encoder<'_, H, W>,
    realm: RealmId,
    extensible: bool,
    prototype: Option<ObjectId>,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    if realm == RealmId::PRIMARY {
        out.u8(4)?;
    } else {
        write_words(out, 91, [realm.index()])?;
    }
    out.flag(extensible)?;
    write_index(out, prototype.map(ObjectId::index))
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
    options: jillclimb_collator_style::Options,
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
    let options = jillclimb_collator_style::Options {
        settings: jillclimb_collator_style::Settings {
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

// Keep the fallible prefix and payload out of the dispatch frame.
// Each temporary can carry an inline host or codec error.
fn write_tagged<H, W, F>(
    out: &mut Encoder<'_, H, W>,
    tag: u8,
    body: F,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
    F: FnOnce(&mut Encoder<'_, H, W>) -> Result<(), SnapshotError<H::Error, W::Error>>,
{
    out.u8(tag)?;
    body(out)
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
        ObjectKind::Array { length, writable } => write_tagged(out, 3, |out| {
            out.u32(length)?;
            out.flag(writable)
        }),
        ObjectKind::BoundFunction { target, count } => {
            write_words(out, 13, [target.index(), count])
        }
        ObjectKind::Proxy { kind, slots } => {
            write_tagged(out, 82, |out| write_proxy(out, kind, slots))
        }
        ObjectKind::ProxyRevoker(proxy) => {
            write_tagged(out, 83, |out| write_index(out, proxy.map(ObjectId::index)))
        }
        ObjectKind::Boolean(b) => write_tagged(out, 4, |out| out.flag(b)),
        ObjectKind::Number(n) => write_tagged(out, 5, |out| out.u64(n.to_bits())),
        ObjectKind::Temporal(value) => {
            write_tagged(out, 80, |out| jillclimb_temporal_record::write(out, value))
        }
        ObjectKind::DurationFormat(options) => write_tagged(out, 77, |out| {
            jillclimb_duration_record::write(out, options)
        }),
        ObjectKind::Duration(head) => write_tagged(out, 81, |out| {
            for n in head {
                out.u64(n.to_bits())?;
            }
            Ok(())
        }),
        ObjectKind::Date(n) => write_tagged(out, 6, |out| out.u64(n.to_bits())),
        ObjectKind::DisposableStack(stack) => write_tagged(out, 46, |out| stack.write(out)),
        ObjectKind::String(id) => write_words(out, 7, [id.index()]),
        ObjectKind::Intl { fallback } => write_words(out, 84, [fallback.index()]),
        ObjectKind::Locale(id) => write_words(out, 23, [id.index()]),
        ObjectKind::DisplayNames(settings) => write_tagged(out, 73, |out| out.u8(settings.token())),
        ObjectKind::DateTimeFormat {
            locale,
            options,
            bound,
        } => write_tagged(out, 24, |out| {
            out.u32(locale.index())?;
            write_index(out, bound.map(ObjectId::index))?;
            jillclimb_date_record::write(out, options)
        }),
        ObjectKind::Collator { options, bound } => {
            write_tagged(out, 52, |out| write_collator(out, options, bound))
        }
        ObjectKind::ListFormat(format) => write_tagged(out, 78, |out| {
            if format.locale() == jillclimb_list_style::Locale::English {
                out.u8(format.kind().tag())?;
            } else {
                out.u8(NAMED_LIST | format.kind().tag())?;
                jillclimb_number_record::write_number_locale(out, format.locale())?;
            }
            out.u8(format.style().tag())
        }),
        ObjectKind::RelativeTimeFormat(options) => write_tagged(out, 79, |out| {
            jillclimb_relative_record::write(out, options)
        }),
        ObjectKind::FormatFunction(formatter) => write_words(out, 25, [formatter.index()]),
        ObjectKind::NumberFormat {
            locale,
            options,
            bound,
        } => write_tagged(out, 26, |out| {
            out.u32(locale.index())?;
            write_index(out, bound.map(ObjectId::index))?;
            jillclimb_number_record::write(out, options)
        }),
        ObjectKind::PluralRules(options) => write_tagged(out, 74, |out| {
            jillclimb_number_record::write_plural(out, options)
        }),
        ObjectKind::Symbol(id) => write_words(out, 8, [id.index()]),
        ObjectKind::StringIterator { string, index } => write_tagged(out, 9, |out| {
            out.u32(string.index())?;
            out.size(index)
        }),
        ObjectKind::AsyncFromSync { iterator, next }
        | ObjectKind::WrappedIterator { iterator, next } => {
            let tag = if matches!(kind, ObjectKind::AsyncFromSync { .. }) {
                61
            } else {
                70
            };
            write_tagged(out, tag, |out| {
                out.u32(iterator.index())?;
                write_index(out, next.map(ObjectId::index))
            })
        }
        ObjectKind::IteratorHelper(state) => write_tagged(out, 71, |out| state.write(out)),
        ObjectKind::IteratorUnwrap(done) => write_tagged(out, 62, |out| out.flag(done)),
        ObjectKind::IteratorReject(iterator) => write_words(out, 63, [iterator.index()]),
        ObjectKind::JointIterator(joint) => write_tagged(out, 72, |out| write_joint(out, joint)),
        ObjectKind::ArrayIterator { array, index, kind } => write_tagged(out, 10, |out| {
            write_index(out, array.map(ObjectId::index))?;
            out.size(index)?;
            out.u8(match kind {
                ArrayIteration::Key => 0,
                ArrayIteration::Value => 1,
                ArrayIteration::Entry => 2,
            })
        }),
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
        ObjectKind::Promise(promise) => write_tagged(out, 14, |out| promise.write_snapshot(out)),
        ObjectKind::PromiseFunction(function) => {
            write_tagged(out, 15, |out| function.write_snapshot(out))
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
        } => write_tagged(out, 35, |out| {
            out.u32(regexp.index())?;
            out.u32(input.index())?;
            out.flag(global)?;
            out.flag(unicode)?;
            out.flag(done)
        }),
        ObjectKind::Segmenter {
            granularity,
            locale,
        } => write_words(out, 18, [granularity.index(), locale.index()]),
        ObjectKind::Segments { segmenter, input } => {
            write_words(out, 19, [segmenter.index(), input.index()])
        }
        ObjectKind::SegmentIterator { segments, index } => write_tagged(out, 20, |out| {
            out.u32(segments.index())?;
            out.size(index)
        }),
        ObjectKind::RawJson => out.u8(21),
        ObjectKind::Arguments { mapped } => write_tagged(out, 22, |out| out.flag(mapped)),
        ObjectKind::ModuleNamespace { program, .. } => write_words(out, 55, [program]),
        ObjectKind::ArrayBuffer(id) => write_words(out, 31, [id.index()]),
        ObjectKind::TypedArray { buffer, view } => write_tagged(out, 32, |out| {
            out.u32(buffer.index())?;
            view.write_snapshot(out)
        }),
        ObjectKind::DataView { buffer, view } => write_tagged(out, 33, |out| {
            out.u32(buffer.index())?;
            view.write_snapshot(out)
        }),
        ObjectKind::WeakRef(target) => write_tagged(out, 53, |out| out.value(target.value())),
        ObjectKind::FinalizationRegistry { cleanup, .. } => write_words(out, 54, [cleanup.index()]),
        ObjectKind::Collection(id) => write_tagged(out, 36, |out| id.write_snapshot(out)),
        ObjectKind::CollectionIterator(cursor) => {
            write_tagged(out, 37, |out| cursor.write_snapshot(out))
        }
        ObjectKind::Generator(state) => {
            let tag = generator_tag(state).ok_or(Fault::InvalidState)?;
            write_tagged(out, 40, |out| out.u8(tag))
        }
        ObjectKind::AsyncGenerator(_) | ObjectKind::Await { .. } => {
            jillclimb_async_record::write(out, kind)
        }
    }
}

// Each fallible read can need a separate host or codec error temporary.
// Decode large payloads separately and forward delegated results directly
// to keep those temporaries out of the common dispatch frame.
fn read_kind<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<ObjectKind, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let tag = input.u8()?;
    if Record::primary_layout(input.origin()) {
        input.work(1)?;
        match tag {
            // Plain and primitive objects, built-ins, functions with
            // captured environments but no home object.
            0 | 2..=5 | 7 | 12 => {}
            84 => jillclimb_realm_roots::IntlRoot::at(input.origin()).keyed_object()?,
            55 => return Err(PRIMARY.error(MigrationIssue::WriterMismatch).into()),
            _ => return Err(PRIMARY.error(MigrationIssue::Schema).into()),
        }
    }
    match tag {
        0 => Ok(ObjectKind::Ordinary),
        1 => Ok(ObjectKind::Error),
        11 => Ok(ObjectKind::HostFunction(None)),
        48 => Ok(ObjectKind::HtmlDda(None)),
        2 => read_builtin(input),
        3 => read_pair(input, Decoder::flag, |length, writable| ObjectKind::Array {
            length,
            writable,
        }),
        13 => read_pair(input, Decoder::u32, |target, count| {
            ObjectKind::BoundFunction {
                target: ObjectId::new(target),
                count,
            }
        }),
        82 => read_proxy(input),
        83 => read_as(input, read_index, |proxy| {
            ObjectKind::ProxyRevoker(proxy.map(ObjectId::new))
        }),
        4 => read_as(input, Decoder::flag, ObjectKind::Boolean),
        5 => read_as(input, Decoder::u64, |bits| {
            ObjectKind::Number(f64::from_bits(bits))
        }),
        6 => read_date(input),
        46 => read_as(input, Stack::read, ObjectKind::DisposableStack),
        80 => read_as(input, jillclimb_temporal_record::read, ObjectKind::Temporal),
        77 => read_as(
            input,
            jillclimb_duration_record::read,
            ObjectKind::DurationFormat,
        ),
        81 => read_as(input, duration_fields, ObjectKind::Duration),
        7 => read_as(input, Decoder::u32, |id| {
            ObjectKind::String(StringId::new(id))
        }),
        73 => Ok(ObjectKind::DisplayNames(
            jillclimb_display_style::Settings::from_token(input.u8()?)
                .ok_or(SnapshotError::Invalid)?,
        )),
        84 => read_as(input, Decoder::u32, |id| ObjectKind::Intl {
            fallback: SymbolId::new(id),
        }),
        23 => read_as(input, Decoder::u32, |id| {
            ObjectKind::Locale(StringId::new(id))
        }),
        24 => read_formatter(input, Formatter::Date),
        52 => read_collator(input),
        78 => {
            let tag = input.u8()?;
            let kind = jillclimb_list_style::Type::from_tag(tag & !NAMED_LIST)
                .ok_or(SnapshotError::Invalid)?;
            let locale = if tag & NAMED_LIST == 0 {
                jillclimb_list_style::Locale::English
            } else {
                let locale = jillclimb_number_record::read_number_locale(input)?;
                if locale == jillclimb_list_style::Locale::English {
                    return Err(SnapshotError::Invalid);
                }
                locale
            };
            let style =
                jillclimb_list_style::Style::from_tag(input.u8()?).ok_or(SnapshotError::Invalid)?;
            Ok(ObjectKind::ListFormat(
                jillclimb_list_style::Format::new(kind, style).with_locale(locale),
            ))
        }
        79 => read_as(
            input,
            jillclimb_relative_record::read,
            ObjectKind::RelativeTimeFormat,
        ),
        25 => read_as(input, Decoder::u32, |id| {
            ObjectKind::FormatFunction(ObjectId::new(id))
        }),
        26 => read_formatter(input, Formatter::Number),
        74 => read_as(
            input,
            jillclimb_number_record::read_plural,
            ObjectKind::PluralRules,
        ),
        8 => read_as(input, Decoder::u32, |id| {
            ObjectKind::Symbol(SymbolId::new(id))
        }),
        9 => read_pair(input, Decoder::size, |string, index| {
            ObjectKind::StringIterator {
                string: StringId::new(string),
                index,
            }
        }),
        61 | 70 => read_pair(input, read_index, |iterator, next| {
            let iterator = ObjectId::new(iterator);
            let next = next.map(ObjectId::new);
            if tag == 61 {
                ObjectKind::AsyncFromSync { iterator, next }
            } else {
                ObjectKind::WrappedIterator { iterator, next }
            }
        }),
        71 => read_as(
            input,
            jillclimb_iterator_state::State::read,
            ObjectKind::IteratorHelper,
        ),
        62 => read_as(input, Decoder::flag, ObjectKind::IteratorUnwrap),
        63 => read_as(input, Decoder::u32, |id| {
            ObjectKind::IteratorReject(ObjectId::new(id))
        }),
        72 => read_as(input, read_joint, ObjectKind::JointIterator),
        10 => read_array_iterator(input),
        12 | 45 => read_function(input, tag == 45),
        14 => read_as(
            input,
            jillclimb_jobs::Promise::read_snapshot,
            ObjectKind::Promise,
        ),
        15 => read_as(
            input,
            jillclimb_jobs::Function::read_snapshot,
            ObjectKind::PromiseFunction,
        ),
        16 => read_as(input, Decoder::u32, |id| {
            ObjectKind::BigInt(BigIntId::new(id))
        }),
        17 | 104 => read_pair(input, Decoder::u32, |source, flags| ObjectKind::RegExp {
            legacy: tag == 17,
            source: StringId::new(source),
            flags: StringId::new(flags),
        }),
        35 => read_regexp_iterator(input),
        18 => read_pair(input, Decoder::u32, |granularity, locale| {
            ObjectKind::Segmenter {
                granularity: StringId::new(granularity),
                locale: StringId::new(locale),
            }
        }),
        19 => read_pair(input, Decoder::u32, |segmenter, input| {
            ObjectKind::Segments {
                segmenter: ObjectId::new(segmenter),
                input: StringId::new(input),
            }
        }),
        20 => read_pair(input, Decoder::size, |segments, index| {
            ObjectKind::SegmentIterator {
                segments: ObjectId::new(segments),
                index,
            }
        }),
        21 => Ok(ObjectKind::RawJson),
        22 => read_as(input, Decoder::flag, |mapped| ObjectKind::Arguments {
            mapped,
        }),
        55 => {
            input
                .origin()
                .require_since(Section::Heap, SnapshotVersion::V13)?;
            read_as(input, Decoder::u32, |program| ObjectKind::ModuleNamespace {
                program,
                exports: None,
            })
        }
        31 => read_as(input, Decoder::u32, |id| {
            ObjectKind::ArrayBuffer(BufferId::new(id))
        }),
        32 => read_pair(input, TypedArray::read_snapshot, |buffer, view| {
            ObjectKind::TypedArray {
                buffer: ObjectId::new(buffer),
                view,
            }
        }),
        33 => read_pair(input, DataView::read_snapshot, |buffer, view| {
            ObjectKind::DataView {
                buffer: ObjectId::new(buffer),
                view,
            }
        }),
        53 => read_as(
            input,
            jillclimb_weak_cell::Target::read,
            ObjectKind::WeakRef,
        ),
        54 => read_as(input, Decoder::u32, |id| ObjectKind::FinalizationRegistry {
            cleanup: ObjectId::new(id),
            last: None,
        }),
        36 => read_as(input, CollectionId::read_snapshot, ObjectKind::Collection),
        37 => read_as(
            input,
            CollectionIterator::read_snapshot,
            ObjectKind::CollectionIterator,
        ),
        41 | 42 => jillclimb_async_record::read(input, tag),
        40 => generator_state(input.u8()?)
            .map(ObjectKind::Generator)
            .ok_or(SnapshotError::Invalid),
        _ => Err(SnapshotError::Invalid),
    }
}

// Apply the constructor inside a single fallible decode. A separate
// Result in each match arm reserves dozens of inline error slots.
fn read_as<'a, H, R, T, U, D, F>(
    input: &mut Decoder<'a, H, R>,
    decode: D,
    make: F,
) -> Result<U, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
    D: FnOnce(&mut Decoder<'a, H, R>) -> Result<T, SnapshotError<H::Error, R::Error>>,
    F: FnOnce(T) -> U,
{
    let value = decode(input)?;
    Ok(make(value))
}

// An identifier or length followed by a typed field or nested record.
fn read_pair<'a, H, R, T, U, D, F>(
    input: &mut Decoder<'a, H, R>,
    decode: D,
    make: F,
) -> Result<U, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
    D: FnOnce(&mut Decoder<'a, H, R>) -> Result<T, SnapshotError<H::Error, R::Error>>,
    F: FnOnce(u32, T) -> U,
{
    let first = input.u32()?;
    let second = decode(input)?;
    Ok(make(first, second))
}

fn read_builtin<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<ObjectKind, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let id = input.u32()?;
    let builtin = Builtin::from_id(id).ok_or(SnapshotError::Invalid)?;
    Ok(ObjectKind::Builtin(builtin))
}

fn read_date<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<ObjectKind, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let bits = input.u64()?;
    let n = f64::from_bits(bits);
    if !n.is_nan() && Time::clip(n).is_none_or(|t| t.number().to_bits() != bits) {
        return Err(SnapshotError::Invalid);
    }
    Ok(ObjectKind::Date(n))
}

fn read_proxy<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<ObjectKind, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    Ok(ObjectKind::Proxy {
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
    })
}

fn read_array_iterator<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<ObjectKind, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let array = read_index(input)?.map(ObjectId::new);
    let index = input.size()?;
    if index > Length::MAX.get() {
        return Err(SnapshotError::Invalid);
    }
    let kind = match input.u8()? {
        0 => ArrayIteration::Key,
        1 => ArrayIteration::Value,
        2 => ArrayIteration::Entry,
        _ => return Err(SnapshotError::Invalid),
    };
    Ok(ObjectKind::ArrayIterator { array, index, kind })
}

fn read_regexp_iterator<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<ObjectKind, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    Ok(ObjectKind::RegExpStringIterator {
        regexp: ObjectId::new(input.u32()?),
        input: StringId::new(input.u32()?),
        global: input.flag()?,
        unicode: input.flag()?,
        done: input.flag()?,
    })
}

fn read_function<H, R>(
    input: &mut Decoder<'_, H, R>,
    has_home: bool,
) -> Result<ObjectKind, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    Ok(ObjectKind::Function {
        program: input.u32()?,
        function: input.u32()?,
        environment: input.u32()?,
        home: if has_home {
            Some(ObjectId::new(input.u32()?))
        } else {
            None
        },
    })
}

fn read_formatter<H, R>(
    input: &mut Decoder<'_, H, R>,
    formatter: Formatter,
) -> Result<ObjectKind, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let locale = StringId::new(input.u32()?);
    let bound = read_index(input)?.map(ObjectId::new);
    match formatter {
        Formatter::Date => Ok(ObjectKind::DateTimeFormat {
            locale,
            bound,
            options: jillclimb_date_record::read(input)?,
        }),
        Formatter::Number => Ok(ObjectKind::NumberFormat {
            locale,
            bound,
            options: jillclimb_number_record::read(input)?,
        }),
    }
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

fn read_key<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<PropertyKey, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    PropertyKey::from_value(input.value()?).ok_or(SnapshotError::Invalid)
}
