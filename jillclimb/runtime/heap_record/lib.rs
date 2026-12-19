//! Logical heap records. Restore derives all internal list links. Only
//! guest object references and slot identities cross the codec boundary.
#![no_std]

use core::num::NonZeroU32;

use jillclimb_buffers::BufferId;
use jillclimb_collator_style::{CaseFirst, Locale, Order, Sensitivity, Usage};
use jillclimb_collection::{CollectionId, CollectionIterator};
use jillclimb_date::DateValue;
use jillclimb_disposal::{Action, Stack};
use jillclimb_heap_fields::{read_index, write_index};
use jillclimb_intrinsic::Builtin;
use jillclimb_length::Length;
use jillclimb_object_kind::{
    ActiveIterator, ArrayIteration, GeneratorState, HostCallable, HostFunctionKey, JointIterator,
    JointKind, ObjectKind, ProxyKind, ProxySlots, ZipMode,
};
use jillclimb_policy::{Fault, Host};
use jillclimb_property::Descriptor;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_typed_array::{DataView, TypedArray};
use jillclimb_value::{
    BigIntId, ExportId, ObjectId, PrivateId, PropertyKey, RealmId, StringId, SymbolId, Value,
};

pub use jillclimb_for_in::KeyRole;
pub use jillclimb_private_element::Member as PrivateMember;

const KEYED_HOST_FUNCTION: u8 = 85;
const HOST_METHOD: u8 = 86;
const STRING: u8 = 1;
const STRING_APPEND: u8 = 106;
const STRING_VIEW: u8 = 107;
const STRING_SPAN: u8 = 109;
const COLLATOR_LOCALE: u8 = 0x80;

// English retains the original kind and style tokens. Only other locales
// carry an intervening canonical name from the number locale codec.
const NAMED_LIST: u8 = 0x80;

/// Indices in a record remain untrusted until the heap checks all references.
pub enum Record<Q> {
    Root(Option<u32>),
    CompactRoot(Option<u32>),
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
    /// Surviving views can publish overlapping or out-of-order storage
    /// after their backing string has been reclaimed.
    StringSpan {
        start: u32,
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
        realm: RealmId,
        kind: ObjectKind<Q>,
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

impl<Q> Record<Q>
where
    Q: Copy + Default,
{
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
                out.named_flag("has_item", item.is_some())?;
                if let Some((previous, value)) = item {
                    out.named_u32("previous", previous)?;
                    out.named_value("value", value)?;
                }
                Ok(())
            }),
            Self::ForIn(object) => write_tagged(out, 10, |out| {
                write_index(out, "for_in_object", object.map(ObjectId::index))
            }),
            Self::ForInKey { owner, name, role } => write_tagged(out, 9, |out| {
                out.named_u32("owner_id", owner)?;
                out.named_u32("name_id", name.index())?;
                out.named_u8(
                    "key_role",
                    match role {
                        KeyRole::Consumed => 0,
                        KeyRole::Pending => 1,
                        KeyRole::Visited => 2,
                    },
                )
            }),
            Self::Realm(scope) => write_words(out, 90, [("realm_id", scope.get())]),
            Self::Export { owner, value } => write_tagged(out, 16, |out| {
                out.named_u32("owner_id", owner)?;
                out.named_flag("has_value", value.is_some())?;
                if let Some(value) = value {
                    out.named_value("value", value)?;
                }
                Ok(())
            }),
            Self::Namespace {
                owner,
                name,
                target,
            } => write_tagged(out, 17, |out| {
                out.named_u32("owner_id", owner.index())?;
                out.named_u32("name_id", name.index())?;
                match target {
                    jillclimb_namespace::Target::Cell(id) => {
                        out.named_flag("namespace_target", false)?;
                        out.named_u32("export_id", id.index())
                    }
                    jillclimb_namespace::Target::Namespace(id) => {
                        out.named_flag("namespace_target", true)?;
                        out.named_u32("namespace_id", id.index())
                    }
                }
            }),
            Self::Root(id) => write_tagged(out, 0, |out| write_index(out, "root", id)),
            Self::CompactRoot(id) => write_tagged(out, 108, |out| write_index(out, "root", id)),
            Self::FinalizationCell(owner, cell) => write_tagged(out, 25, |out| {
                out.named_u32("owner_id", owner.index())?;
                cell.write(out)
            }),
            Self::Parameter { cell, attached } => {
                write_words(
                    out,
                    if attached { 11 } else { 6 },
                    [("property_index", cell.property), ("scope", cell.scope)],
                )?;
                out.named_value("value", cell.value)
            }
            Self::BoundArgument(value) => {
                write_tagged(out, 7, |out| out.named_value("bound_argument", value))
            }
            Self::RegExpHead(head) => write_tagged(out, 104, |out| head.write(out)),
            Self::RegExpTail(tail) => write_tagged(out, 105, |out| tail.write(out)),
            Self::DurationTail(fields) => write_tagged(out, 20, |out| {
                for n in fields {
                    out.named_u64("duration_bits", n.to_bits())?;
                }
                Ok(())
            }),
            Self::JointItem(item) => item.write(out),
            Self::String { end } => write_words(out, STRING, [("string_end", end)]),
            Self::StringAppend { end } => write_words(out, STRING_APPEND, [("string_end", end)]),
            Self::StringSpan { start, end } => write_words(
                out,
                STRING_SPAN,
                [("string_start", start), ("string_end", end)],
            ),
            Self::StringView { start, end } => write_words(
                out,
                STRING_VIEW,
                [("string_start", start), ("string_end", end)],
            ),
            Self::Symbol(description) => write_tagged(out, 2, |out| {
                write_index(out, "symbol_description", description.map(StringId::index))
            }),
            Self::RegisteredSymbol(name) => {
                write_words(out, 3, [("registered_symbol_id", name.index())])
            }
            Self::Resource { root, action } => write_tagged(out, 18, |out| {
                out.named_u32("root_id", root.index())?;
                action.write(out)
            }),
            Self::Private {
                owner,
                name,
                member,
            } => write_tagged(out, 15, |out| {
                out.named_u32("owner_id", owner.index())?;
                out.named_u32("private_id", name.index())?;
                jillclimb_heap_fields::write_member(out, member)
            }),
            Self::Template {
                program,
                target,
                cooked,
            } => write_words(
                out,
                8,
                [
                    ("program_id", program),
                    ("template_target", target),
                    ("cooked_id", cooked.index()),
                ],
            ),
            Self::Object {
                realm,
                kind,
                prototype,
                extensible,
            } => {
                write_object_header(out, realm, extensible, prototype)?;
                write_kind(out, kind)?;
                out.end()
            }
            Self::Property {
                owner,
                key,
                descriptor,
            } => write_tagged(out, 5, |out| {
                out.begin("property")?;
                out.named_u32("owner_id", owner.index())?;
                out.named_value("key", key.value())?;
                jillclimb_heap_fields::write_descriptor(out, descriptor)?;
                out.end()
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
        let tag = input.named_u8("kind")?;
        match tag {
            12 => read_as(input, ClassField::read, Self::ClassField),
            13 => Self::read_argument(input),
            10 => read_as(
                input,
                |input| read_index(input, "for_in_object"),
                |id| Self::ForIn(id.map(ObjectId::new)),
            ),
            9 => Self::read_for_in_key(input),
            90 => read_as(input, read_scope, Self::Realm),
            16 => Self::read_export(input),
            17 => Self::read_namespace(input),
            0 => read_as(input, |input| read_index(input, "root"), Self::Root),
            108 if input.supports_compact_roots() => {
                read_as(input, |input| read_index(input, "root"), Self::CompactRoot)
            }
            6 | 11 => read_as(input, Parameter::read, |cell| Self::Parameter {
                cell,
                attached: tag == 11,
            }),
            7 => read_as(
                input,
                |input| input.named_value("bound_argument"),
                Self::BoundArgument,
            ),
            104 => read_as(input, jillclimb_regexp_record::Head::read, Self::RegExpHead),
            105 => read_as(input, jillclimb_regexp_record::Tail::read, Self::RegExpTail),
            20 => read_as(input, duration_fields, Self::DurationTail),
            25 => read_pair(
                input,
                "owner_id",
                jillclimb_weak_cell::Cell::read,
                |owner, cell| Self::FinalizationCell(ObjectId::new(owner), cell),
            ),
            28 => read_as(input, JointItem::read, Self::JointItem),
            STRING => read_as(
                input,
                |input| input.named_u32("string_end"),
                |end| Self::String { end },
            ),
            STRING_APPEND => read_as(
                input,
                |input| input.named_u32("string_end"),
                |end| Self::StringAppend { end },
            ),
            STRING_SPAN if !input.legacy_gc() => read_pair(
                input,
                "string_start",
                |input| input.named_u32("string_end"),
                |start, end| Self::StringSpan { start, end },
            ),
            STRING_VIEW => read_pair(
                input,
                "string_start",
                |input| input.named_u32("string_end"),
                |start, end| Self::StringView { start, end },
            ),
            2 => read_as(
                input,
                |input| read_index(input, "symbol_description"),
                |name| Self::Symbol(name.map(StringId::new)),
            ),
            3 => read_as(
                input,
                |input| input.named_u32("registered_symbol_id"),
                |name| Self::RegisteredSymbol(StringId::new(name)),
            ),
            18 => read_pair(input, "root_id", Action::read, |root, action| {
                Self::Resource {
                    root: ObjectId::new(root),
                    action,
                }
            }),
            15 => Self::read_private(input),
            8 => Ok(Self::Template {
                program: input.named_u32("program_id")?,
                target: input.named_u32("template_target")?,
                cooked: ObjectId::new(input.named_u32("cooked_id")?),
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
        let owner = input.named_u32("owner_id")?;
        let value = if input.named_flag("has_value")? {
            Some(input.named_value("value")?)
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
        let owner = ObjectId::new(input.named_u32("owner_id")?);
        let name = StringId::new(input.named_u32("name_id")?);
        let target = if input.named_flag("namespace_target")? {
            jillclimb_namespace::Target::Namespace(ObjectId::new(input.named_u32("namespace_id")?))
        } else {
            jillclimb_namespace::Target::Cell(
                ExportId::new(input.named_u32("export_id")?).ok_or(SnapshotError::Invalid)?,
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
        input.begin("object")?;
        let object = Self::Object {
            realm,
            extensible: input.named_flag("extensible")?,
            prototype: read_index(input, "prototype")?.map(ObjectId::new),
            kind: read_kind(input)?,
        };
        input.end()?;
        Ok(object)
    }

    fn read_property<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        input.begin("property")?;
        let property = Self::Property {
            owner: ObjectId::new(input.named_u32("owner_id")?),
            key: read_key(input)?,
            descriptor: jillclimb_heap_fields::read_descriptor(input)?,
        };
        input.end()?;
        Ok(property)
    }

    fn read_private<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        Ok(Self::Private {
            owner: ObjectId::new(input.named_u32("owner_id")?),
            name: PrivateId::new(input.named_u32("private_id")?).ok_or(SnapshotError::Invalid)?,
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
            owner: input.named_u32("owner_id")?,
            name: StringId::new(input.named_u32("name_id")?),
            role: match input.named_u8("key_role")? {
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
        let item = if input.named_flag("has_item")? {
            Some((input.named_u32("previous")?, input.named_value("value")?))
        } else {
            None
        };
        Ok(Self::Argument(item))
    }
}

/// A cleanup or weak registration follows its owner and its predecessor.
/// Rebuild this ordering from the snapshot stream. The host can still move
/// an intact link, so check its issued position on each borrowed view.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RegistrationLink {
    owner: ObjectId,
    slot: NonZeroU32,
    previous: Option<NonZeroU32>,
}

impl RegistrationLink {
    pub fn new<E>(
        owner: ObjectId,
        index: u32,
        previous: Option<NonZeroU32>,
    ) -> Result<Self, Fault<E>> {
        let slot = NonZeroU32::new(index).ok_or(Fault::InvalidState)?;
        if owner.index() >= index || previous.is_some_and(|p| p.get() <= owner.index() || p >= slot)
        {
            return Err(Fault::InvalidState);
        }
        Ok(Self {
            owner,
            slot,
            previous,
        })
    }

    pub const fn owner(self) -> ObjectId {
        self.owner
    }

    pub const fn previous(self) -> Option<NonZeroU32> {
        self.previous
    }

    pub const fn slot(self) -> NonZeroU32 {
        self.slot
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
            class: ObjectId::new(input.named_u32("class_id")?),
            key: read_key(input)?,
            initializer: ObjectId::new(input.named_u32("initializer_id")?),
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
        write_words(out, 12, [("class_id", self.class.index())])?;
        out.named_value("key", self.key.value())?;
        out.named_u32("initializer_id", self.initializer.index())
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
            object: ObjectId::new(input.named_u32("object_id")?),
            method: read_index(input, "method")?.map(ObjectId::new),
            done: input.named_flag("done")?,
            key: if input.named_flag("has_key")? {
                Some(read_key(input)?)
            } else {
                None
            },
            padding: input.named_value("padding")?,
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
        write_words(out, 28, [("object_id", self.object.index())])?;
        write_index(out, "method", self.method.map(ObjectId::index))?;
        out.named_flag("done", self.done)?;
        out.named_flag("has_key", self.key.is_some())?;
        if let Some(key) = self.key {
            out.named_value("key", key.value())?;
        }
        out.named_value("padding", self.padding)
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
            property: input.named_u32("property_index")?,
            scope: input.named_u32("scope")?,
            value: input.named_value("value")?,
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
    NonZeroU32::new(input.named_u32("realm_id")?).ok_or(SnapshotError::Invalid)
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
        out.named_u8("kind", 4)?;
    } else {
        write_words(out, 91, [("realm_id", realm.index())])?;
    }
    out.begin("object")?;
    out.named_flag("extensible", extensible)?;
    write_index(out, "prototype", prototype.map(ObjectId::index))
}

// Sharing the tagged word prefix avoids accumulating fallible write
// temporaries for each object brand in the dispatch frame.
fn write_words<H, W, const N: usize>(
    out: &mut Encoder<'_, H, W>,
    tag: u8,
    words: [(&'static str, u32); N],
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    out.named_u8("kind", tag)?;
    for (name, word) in words {
        out.named_u32(name, word)?;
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
    out.named_u8(
        "proxy_kind",
        match kind {
            ProxyKind::Object => 0,
            ProxyKind::Function => 1,
            ProxyKind::Constructor => 2,
        },
    )?;
    out.named_flag("has_slots", slots.is_some())?;
    if let Some(slots) = slots {
        out.named_u32("target_id", slots.target.index())?;
        out.named_u32("handler_id", slots.handler.index())?;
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
    write_index(out, "bound", bound.map(ObjectId::index))?;
    let settings = options.settings;
    let usage = settings.order.usage().tag();
    let locale = settings.order.locale();
    if locale == Locale::English {
        out.named_u8("usage", usage)?;
    } else {
        out.named_u8("usage", COLLATOR_LOCALE | usage)?;
        out.named_u8("locale_tag", locale.tag())?;
    }
    out.named_u8("sensitivity", settings.sensitivity.tag())?;
    out.named_flag("ignore_punctuation", settings.ignore_punctuation)?;
    out.named_flag("numeric", settings.numeric)?;
    out.named_u8("case_first", settings.case_first.tag())?;
    out.named_flag("retain_case_first", options.retain_case_first)?;
    out.named_flag("retain_numeric", options.retain_numeric)
}

fn read_collator<H, R, Q>(
    input: &mut Decoder<'_, H, R>,
) -> Result<ObjectKind<Q>, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let bound = read_index(input, "bound")?.map(ObjectId::new);
    let tag = input.named_u8("usage")?;
    let usage = Usage::from_tag(tag & !COLLATOR_LOCALE).ok_or(SnapshotError::Invalid)?;
    let locale = if tag & COLLATOR_LOCALE == 0 {
        Locale::English
    } else {
        let locale =
            Locale::from_tag(input.named_u8("locale_tag")?).ok_or(SnapshotError::Invalid)?;
        if locale == Locale::English {
            return Err(SnapshotError::Invalid);
        }
        locale
    };
    let options = jillclimb_collator_style::Options {
        settings: jillclimb_collator_style::Settings {
            order: Order::new(locale, usage).ok_or(SnapshotError::Invalid)?,
            sensitivity: Sensitivity::from_tag(input.named_u8("sensitivity")?)
                .ok_or(SnapshotError::Invalid)?,
            ignore_punctuation: input.named_flag("ignore_punctuation")?,
            numeric: input.named_flag("numeric")?,
            case_first: CaseFirst::from_tag(input.named_u8("case_first")?)
                .ok_or(SnapshotError::Invalid)?,
        },
        retain_case_first: input.named_flag("retain_case_first")?,
        retain_numeric: input.named_flag("retain_numeric")?,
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
    out.named_u8("kind", tag)?;
    body(out)
}

fn write_kind<H, W, Q>(
    out: &mut Encoder<'_, H, W>,
    kind: ObjectKind<Q>,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    Q: Copy,
    H: Host,
    W: Writer,
{
    match kind {
        ObjectKind::Ordinary => out.named_u8("kind", 0),
        ObjectKind::Error => out.named_u8("kind", 1),
        // Function identity is guest state. The selector is host authority.
        ObjectKind::HostFunction(brand, _) => match brand {
            HostCallable::Function => out.named_u8("kind", 11),
            HostCallable::HtmlDda => out.named_u8("kind", 48),
            HostCallable::Keyed(key) => write_tagged(out, KEYED_HOST_FUNCTION, |out| {
                out.named_u64("host_function_key", key.0)
            }),
        },
        ObjectKind::HostMethod {
            binding,
            context,
            method,
            constructor,
            ..
        } => write_tagged(out, HOST_METHOD, |out| {
            out.named_u32("host_binding_id", binding.index())?;
            out.named_u32("host_context_id", context.index())?;
            out.named_u32("host_method_id", method)?;
            out.named_flag("host_constructor", constructor)
        }),
        ObjectKind::Builtin(builtin) => write_words(out, 2, [("builtin_id", builtin.id())]),
        ObjectKind::Array { length, writable } => write_tagged(out, 3, |out| {
            out.named_u32("length", length)?;
            out.named_flag("writable", writable)
        }),
        ObjectKind::BoundFunction { target, count } => write_words(
            out,
            13,
            [("target_id", target.index()), ("bound_count", count)],
        ),
        ObjectKind::Proxy { kind, slots } => {
            write_tagged(out, 82, |out| write_proxy(out, kind, slots))
        }
        ObjectKind::ProxyRevoker(proxy) => write_tagged(out, 83, |out| {
            write_index(out, "proxy", proxy.map(ObjectId::index))
        }),
        ObjectKind::Boolean(b) => write_tagged(out, 4, |out| out.named_flag("boxed_boolean", b)),
        ObjectKind::Number(n) => write_tagged(out, 5, |out| {
            out.named_u64("boxed_number_bits", n.to_bits())
        }),
        ObjectKind::Temporal(value) => {
            write_tagged(out, 80, |out| jillclimb_temporal_record::write(out, value))
        }
        ObjectKind::DurationFormat(options) => write_tagged(out, 77, |out| {
            jillclimb_duration_record::write(out, options)
        }),
        ObjectKind::Duration(head) => write_tagged(out, 81, |out| {
            for n in head {
                out.named_u64("duration_bits", n.to_bits())?;
            }
            Ok(())
        }),
        ObjectKind::Date(n) => write_tagged(out, 6, |out| out.named_u64("date_bits", n.to_bits())),
        ObjectKind::DisposableStack(stack) => write_tagged(out, 46, |out| stack.write(out)),
        ObjectKind::String(id) => write_words(out, 7, [("boxed_string_id", id.index())]),
        ObjectKind::Intl { fallback } => {
            write_words(out, 84, [("intl_fallback_id", fallback.index())])
        }
        ObjectKind::Locale(id) => write_words(out, 23, [("locale_id", id.index())]),
        ObjectKind::DisplayNames(settings) => write_tagged(out, 73, |out| {
            out.named_u8("display_names", settings.token())
        }),
        ObjectKind::DateTimeFormat {
            locale,
            options,
            bound,
        } => write_tagged(out, 24, |out| {
            out.named_u32("locale_id", locale.index())?;
            write_index(out, "bound", bound.map(ObjectId::index))?;
            jillclimb_date_record::write(out, options)
        }),
        ObjectKind::Collator { options, bound } => {
            write_tagged(out, 52, |out| write_collator(out, options, bound))
        }
        ObjectKind::ListFormat(format) => write_tagged(out, 78, |out| {
            if format.locale() == jillclimb_list_style::Locale::English {
                out.named_u8("list_kind", format.kind().tag())?;
            } else {
                out.named_u8("list_kind", NAMED_LIST | format.kind().tag())?;
                jillclimb_number_record::write_number_locale(out, format.locale())?;
            }
            out.named_u8("list_style", format.style().tag())
        }),
        ObjectKind::RelativeTimeFormat(options) => write_tagged(out, 79, |out| {
            jillclimb_relative_record::write(out, options)
        }),
        ObjectKind::FormatFunction(formatter) => {
            write_words(out, 25, [("formatter_id", formatter.index())])
        }
        ObjectKind::NumberFormat {
            locale,
            options,
            bound,
        } => write_tagged(out, 26, |out| {
            out.named_u32("locale_id", locale.index())?;
            write_index(out, "bound", bound.map(ObjectId::index))?;
            jillclimb_number_record::write(out, options)
        }),
        ObjectKind::PluralRules(options) => write_tagged(out, 74, |out| {
            jillclimb_number_record::write_plural(out, options)
        }),
        ObjectKind::Symbol(id) => write_words(out, 8, [("boxed_symbol_id", id.index())]),
        ObjectKind::StringIterator { string, index } => write_tagged(out, 9, |out| {
            out.named_u32("string_id", string.index())?;
            out.named_size("index", index)
        }),
        ObjectKind::AsyncFromSync { iterator, next }
        | ObjectKind::WrappedIterator { iterator, next } => {
            let tag = if matches!(kind, ObjectKind::AsyncFromSync { .. }) {
                61
            } else {
                70
            };
            write_tagged(out, tag, |out| {
                out.named_u32("iterator_id", iterator.index())?;
                write_index(out, "next", next.map(ObjectId::index))
            })
        }
        ObjectKind::IteratorHelper(state) => write_tagged(out, 71, |out| state.write(out)),
        ObjectKind::IteratorUnwrap(done) => {
            write_tagged(out, 62, |out| out.named_flag("done", done))
        }
        ObjectKind::IteratorReject(iterator) => {
            write_words(out, 63, [("iterator_id", iterator.index())])
        }
        ObjectKind::JointIterator(joint) => write_tagged(out, 72, |out| write_joint(out, joint)),
        ObjectKind::ArrayIterator { array, index, kind } => write_tagged(out, 10, |out| {
            write_index(out, "array", array.map(ObjectId::index))?;
            out.named_size("index", index)?;
            out.named_u8(
                "iteration_kind",
                match kind {
                    ArrayIteration::Key => 0,
                    ArrayIteration::Value => 1,
                    ArrayIteration::Entry => 2,
                },
            )
        }),
        ObjectKind::Function {
            program,
            function,
            environment,
            home,
        } => {
            if let Some(home) = home {
                write_words(
                    out,
                    45,
                    [
                        ("program_id", program),
                        ("function_id", function),
                        ("environment_id", environment),
                        ("home_id", home.index()),
                    ],
                )
            } else {
                write_words(
                    out,
                    12,
                    [
                        ("program_id", program),
                        ("function_id", function),
                        ("environment_id", environment),
                    ],
                )
            }
        }
        ObjectKind::Promise(promise) => write_tagged(out, 14, |out| promise.write_snapshot(out)),
        ObjectKind::PromiseFunction(function) => {
            write_tagged(out, 15, |out| function.write_snapshot(out))
        }
        ObjectKind::BigInt(id) => write_words(out, 16, [("boxed_bigint_id", id.index())]),
        ObjectKind::RegExp {
            source,
            flags,
            legacy,
        } => {
            let tag = if legacy { 17 } else { 104 };
            write_words(
                out,
                tag,
                [("source_id", source.index()), ("flags_id", flags.index())],
            )
        }
        ObjectKind::RegExpStringIterator {
            regexp,
            input,
            global,
            unicode,
            done,
        } => write_tagged(out, 35, |out| {
            out.named_u32("regexp_id", regexp.index())?;
            out.named_u32("input_id", input.index())?;
            out.named_flag("global", global)?;
            out.named_flag("unicode", unicode)?;
            out.named_flag("done", done)
        }),
        ObjectKind::Segmenter {
            granularity,
            locale,
        } => write_words(
            out,
            18,
            [
                ("granularity_id", granularity.index()),
                ("locale_id", locale.index()),
            ],
        ),
        ObjectKind::Segments { segmenter, input } => write_words(
            out,
            19,
            [
                ("segmenter_id", segmenter.index()),
                ("input_id", input.index()),
            ],
        ),
        ObjectKind::SegmentIterator { segments, index } => write_tagged(out, 20, |out| {
            out.named_u32("segments_id", segments.index())?;
            out.named_size("index", index)
        }),
        ObjectKind::RawJson => out.named_u8("kind", 21),
        ObjectKind::Arguments { mapped } => {
            write_tagged(out, 22, |out| out.named_flag("mapped", mapped))
        }
        ObjectKind::ModuleNamespace { program, .. } => {
            write_words(out, 55, [("program_id", program)])
        }
        ObjectKind::ArrayBuffer(id) => write_words(out, 31, [("array_buffer_id", id.index())]),
        ObjectKind::TypedArray { buffer, view } => write_tagged(out, 32, |out| {
            out.named_u32("buffer_id", buffer.index())?;
            view.write_snapshot(out)
        }),
        ObjectKind::DataView { buffer, view } => write_tagged(out, 33, |out| {
            out.named_u32("buffer_id", buffer.index())?;
            view.write_snapshot(out)
        }),
        ObjectKind::WeakRef(target) => {
            write_tagged(out, 53, |out| out.named_value("target", target.value()))
        }
        ObjectKind::FinalizationRegistry { cleanup } => {
            write_words(out, 54, [("cleanup_id", cleanup.index())])
        }
        ObjectKind::Collection(id) => write_tagged(out, 36, |out| id.write_snapshot(out)),
        ObjectKind::CollectionIterator(cursor) => {
            write_tagged(out, 37, |out| cursor.write_snapshot(out))
        }
        ObjectKind::Generator(state) => {
            let tag = generator_tag(state).ok_or(Fault::InvalidState)?;
            write_tagged(out, 40, |out| out.named_u8("generator_state", tag))
        }
        ObjectKind::AsyncGenerator(_) | ObjectKind::Await { .. } => {
            jillclimb_async_record::write(out, kind)
        }
    }
}

// Each fallible read can need a separate host or codec error temporary.
// Decode large payloads separately and forward delegated results directly
// to keep those temporaries out of the common dispatch frame.
fn read_kind<H, R, Q>(
    input: &mut Decoder<'_, H, R>,
) -> Result<ObjectKind<Q>, SnapshotError<H::Error, R::Error>>
where
    Q: Copy + Default,
    H: Host,
    R: Reader,
{
    let tag = input.named_u8("kind")?;
    match tag {
        0 => Ok(ObjectKind::Ordinary),
        1 => Ok(ObjectKind::Error),
        11 => Ok(ObjectKind::host_function(HostCallable::Function)),
        48 => Ok(ObjectKind::host_function(HostCallable::HtmlDda)),
        KEYED_HOST_FUNCTION if input.supports_host_bindings() => read_as(
            input,
            |input| input.named_u64("host_function_key"),
            |key| ObjectKind::host_function(HostCallable::Keyed(HostFunctionKey(key))),
        ),
        HOST_METHOD if input.supports_host_bindings() => read_host_method(input),
        2 => read_builtin(input),
        3 => read_pair(
            input,
            "length",
            |input| input.named_flag("writable"),
            |length, writable| ObjectKind::Array { length, writable },
        ),
        13 => read_pair(
            input,
            "target_id",
            |input| input.named_u32("bound_count"),
            |target, count| ObjectKind::BoundFunction {
                target: ObjectId::new(target),
                count,
            },
        ),
        82 => read_proxy(input),
        83 => read_as(
            input,
            |input| read_index(input, "proxy"),
            |proxy| ObjectKind::ProxyRevoker(proxy.map(ObjectId::new)),
        ),
        4 => read_as(
            input,
            |input| input.named_flag("boxed_boolean"),
            ObjectKind::Boolean,
        ),
        5 => read_as(
            input,
            |input| input.named_u64("boxed_number_bits"),
            |bits| ObjectKind::Number(f64::from_bits(bits)),
        ),
        6 => read_date(input),
        46 => read_as(input, Stack::read, ObjectKind::DisposableStack),
        80 => read_as(input, jillclimb_temporal_record::read, ObjectKind::Temporal),
        77 => read_as(
            input,
            jillclimb_duration_record::read,
            ObjectKind::DurationFormat,
        ),
        81 => read_as(input, duration_fields, ObjectKind::Duration),
        7 => read_as(
            input,
            |input| input.named_u32("boxed_string_id"),
            |id| ObjectKind::String(StringId::new(id)),
        ),
        73 => Ok(ObjectKind::DisplayNames(
            jillclimb_display_style::Settings::from_token(input.named_u8("display_names")?)
                .ok_or(SnapshotError::Invalid)?,
        )),
        84 => read_as(
            input,
            |input| input.named_u32("intl_fallback_id"),
            |id| ObjectKind::Intl {
                fallback: SymbolId::new(id),
            },
        ),
        23 => read_as(
            input,
            |input| input.named_u32("locale_id"),
            |id| ObjectKind::Locale(StringId::new(id)),
        ),
        24 => read_formatter(input, Formatter::Date),
        52 => read_collator(input),
        78 => {
            let tag = input.named_u8("list_kind")?;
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
            let style = jillclimb_list_style::Style::from_tag(input.named_u8("list_style")?)
                .ok_or(SnapshotError::Invalid)?;
            Ok(ObjectKind::ListFormat(
                jillclimb_list_style::Format::new(kind, style).with_locale(locale),
            ))
        }
        79 => read_as(
            input,
            jillclimb_relative_record::read,
            ObjectKind::RelativeTimeFormat,
        ),
        25 => read_as(
            input,
            |input| input.named_u32("formatter_id"),
            |id| ObjectKind::FormatFunction(ObjectId::new(id)),
        ),
        26 => read_formatter(input, Formatter::Number),
        74 => read_as(
            input,
            jillclimb_number_record::read_plural,
            ObjectKind::PluralRules,
        ),
        8 => read_as(
            input,
            |input| input.named_u32("boxed_symbol_id"),
            |id| ObjectKind::Symbol(SymbolId::new(id)),
        ),
        9 => read_pair(
            input,
            "string_id",
            |input| input.named_size("index"),
            |string, index| ObjectKind::StringIterator {
                string: StringId::new(string),
                index,
            },
        ),
        61 | 70 => read_pair(
            input,
            "iterator_id",
            |input| read_index(input, "next"),
            |iterator, next| {
                let iterator = ObjectId::new(iterator);
                let next = next.map(ObjectId::new);
                if tag == 61 {
                    ObjectKind::AsyncFromSync { iterator, next }
                } else {
                    ObjectKind::WrappedIterator { iterator, next }
                }
            },
        ),
        71 => read_as(
            input,
            jillclimb_iterator_state::State::read,
            ObjectKind::IteratorHelper,
        ),
        62 => read_as(
            input,
            |input| input.named_flag("done"),
            ObjectKind::IteratorUnwrap,
        ),
        63 => read_as(
            input,
            |input| input.named_u32("iterator_id"),
            |id| ObjectKind::IteratorReject(ObjectId::new(id)),
        ),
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
        16 => read_as(
            input,
            |input| input.named_u32("boxed_bigint_id"),
            |id| ObjectKind::BigInt(BigIntId::new(id)),
        ),
        17 | 104 => read_pair(
            input,
            "source_id",
            |input| input.named_u32("flags_id"),
            |source, flags| ObjectKind::RegExp {
                legacy: tag == 17,
                source: StringId::new(source),
                flags: StringId::new(flags),
            },
        ),
        35 => read_regexp_iterator(input),
        18 => read_pair(
            input,
            "granularity_id",
            |input| input.named_u32("locale_id"),
            |granularity, locale| ObjectKind::Segmenter {
                granularity: StringId::new(granularity),
                locale: StringId::new(locale),
            },
        ),
        19 => read_pair(
            input,
            "segmenter_id",
            |input| input.named_u32("input_id"),
            |segmenter, input| ObjectKind::Segments {
                segmenter: ObjectId::new(segmenter),
                input: StringId::new(input),
            },
        ),
        20 => read_pair(
            input,
            "segments_id",
            |input| input.named_size("index"),
            |segments, index| ObjectKind::SegmentIterator {
                segments: ObjectId::new(segments),
                index,
            },
        ),
        21 => Ok(ObjectKind::RawJson),
        22 => read_as(
            input,
            |input| input.named_flag("mapped"),
            |mapped| ObjectKind::Arguments { mapped },
        ),
        55 => read_as(
            input,
            |input| input.named_u32("program_id"),
            |program| ObjectKind::ModuleNamespace { program },
        ),
        31 => read_as(input, BufferId::read_snapshot, ObjectKind::ArrayBuffer),
        32 => read_pair(
            input,
            "buffer_id",
            TypedArray::read_snapshot,
            |buffer, view| ObjectKind::TypedArray {
                buffer: ObjectId::new(buffer),
                view,
            },
        ),
        33 => read_pair(
            input,
            "buffer_id",
            DataView::read_snapshot,
            |buffer, view| ObjectKind::DataView {
                buffer: ObjectId::new(buffer),
                view,
            },
        ),
        53 => read_as(
            input,
            |input| jillclimb_weak_cell::Target::read(input, "target"),
            ObjectKind::WeakRef,
        ),
        54 => read_as(
            input,
            |input| input.named_u32("cleanup_id"),
            |id| ObjectKind::FinalizationRegistry {
                cleanup: ObjectId::new(id),
            },
        ),
        36 => read_as(input, CollectionId::read_snapshot, ObjectKind::Collection),
        37 => read_as(
            input,
            CollectionIterator::read_snapshot,
            ObjectKind::CollectionIterator,
        ),
        41 | 42 => jillclimb_async_record::read(input, tag),
        40 => generator_state(input.named_u8("generator_state")?)
            .map(ObjectKind::Generator)
            .ok_or(SnapshotError::Invalid),
        _ => Err(SnapshotError::Invalid),
    }
}

fn read_host_method<H, R, Q>(
    input: &mut Decoder<'_, H, R>,
) -> Result<ObjectKind<Q>, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    Ok(ObjectKind::host_method(
        ObjectId::new(input.named_u32("host_binding_id")?),
        ObjectId::new(input.named_u32("host_context_id")?),
        input.named_u32("host_method_id")?,
        input.named_flag("host_constructor")?,
    ))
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
    name: &'static str,
    decode: D,
    make: F,
) -> Result<U, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
    D: FnOnce(&mut Decoder<'a, H, R>) -> Result<T, SnapshotError<H::Error, R::Error>>,
    F: FnOnce(u32, T) -> U,
{
    let first = input.named_u32(name)?;
    let second = decode(input)?;
    Ok(make(first, second))
}

fn read_builtin<H, R, Q>(
    input: &mut Decoder<'_, H, R>,
) -> Result<ObjectKind<Q>, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let id = input.named_u32("builtin_id")?;
    let builtin = Builtin::from_id(id).ok_or(SnapshotError::Invalid)?;
    Ok(ObjectKind::Builtin(builtin))
}

fn read_date<H, R, Q>(
    input: &mut Decoder<'_, H, R>,
) -> Result<ObjectKind<Q>, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let date = DateValue::from_bits(input.named_u64("date_bits")?).ok_or(SnapshotError::Invalid)?;
    Ok(ObjectKind::Date(date))
}

fn read_proxy<H, R, Q>(
    input: &mut Decoder<'_, H, R>,
) -> Result<ObjectKind<Q>, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    Ok(ObjectKind::Proxy {
        kind: match input.named_u8("proxy_kind")? {
            0 => ProxyKind::Object,
            1 => ProxyKind::Function,
            2 => ProxyKind::Constructor,
            _ => return Err(SnapshotError::Invalid),
        },
        slots: if input.named_flag("has_slots")? {
            Some(ProxySlots {
                target: ObjectId::new(input.named_u32("target_id")?),
                handler: ObjectId::new(input.named_u32("handler_id")?),
            })
        } else {
            None
        },
    })
}

fn read_array_iterator<H, R, Q>(
    input: &mut Decoder<'_, H, R>,
) -> Result<ObjectKind<Q>, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let array = read_index(input, "array")?.map(ObjectId::new);
    let index = input.named_size("index")?;
    if index > Length::MAX.get() {
        return Err(SnapshotError::Invalid);
    }
    let kind = match input.named_u8("iteration_kind")? {
        0 => ArrayIteration::Key,
        1 => ArrayIteration::Value,
        2 => ArrayIteration::Entry,
        _ => return Err(SnapshotError::Invalid),
    };
    Ok(ObjectKind::ArrayIterator { array, index, kind })
}

fn read_regexp_iterator<H, R, Q>(
    input: &mut Decoder<'_, H, R>,
) -> Result<ObjectKind<Q>, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    Ok(ObjectKind::RegExpStringIterator {
        regexp: ObjectId::new(input.named_u32("regexp_id")?),
        input: StringId::new(input.named_u32("input_id")?),
        global: input.named_flag("global")?,
        unicode: input.named_flag("unicode")?,
        done: input.named_flag("done")?,
    })
}

fn read_function<H, R, Q>(
    input: &mut Decoder<'_, H, R>,
    has_home: bool,
) -> Result<ObjectKind<Q>, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    Ok(ObjectKind::Function {
        program: input.named_u32("program_id")?,
        function: input.named_u32("function_id")?,
        environment: input.named_u32("environment_id")?,
        home: if has_home {
            Some(ObjectId::new(input.named_u32("home_id")?))
        } else {
            None
        },
    })
}

fn read_formatter<H, R, Q>(
    input: &mut Decoder<'_, H, R>,
    formatter: Formatter,
) -> Result<ObjectKind<Q>, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let locale = StringId::new(input.named_u32("locale_id")?);
    let bound = read_index(input, "bound")?.map(ObjectId::new);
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
        let bits = input.named_u64("duration_bits")?;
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
    out.named_u8(
        "generator_state",
        generator_tag(joint.state).ok_or(Fault::InvalidState)?,
    )?;
    out.named_u32("joint_count", joint.count)?;
    match joint.kind {
        JointKind::Concat(active) => {
            if active.is_some() != (joint.state == GeneratorState::SuspendedYield) {
                return Err(Fault::InvalidState.into());
            }
            out.named_u8("joint_kind", 0)?;
            if let Some(active) = active {
                out.named_u32("active_index", active.index)?;
                out.named_u32("iterator_id", active.iterator.index())?;
                write_index(out, "next", Some(active.next.index()))?;
            }
            Ok(())
        }
        JointKind::Zip(mode) | JointKind::Keyed(mode) => {
            out.named_u8("joint_kind", 1)?;
            out.named_flag("keyed", matches!(joint.kind, JointKind::Keyed(_)))?;
            out.named_u8(
                "zip_mode",
                match mode {
                    ZipMode::Shortest => 0,
                    ZipMode::Longest => 1,
                    ZipMode::Strict => 2,
                },
            )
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
    let state =
        generator_state(input.named_u8("generator_state")?).ok_or(SnapshotError::Invalid)?;
    let count = input.named_u32("joint_count")?;
    let kind = match input.named_u8("joint_kind")? {
        0 => {
            let active = if state == GeneratorState::SuspendedYield {
                let index = input.named_u32("active_index")?;
                if index >= count {
                    return Err(SnapshotError::Invalid);
                }
                Some(ActiveIterator {
                    index,
                    iterator: ObjectId::new(input.named_u32("iterator_id")?),
                    next: ObjectId::new(read_index(input, "next")?.ok_or(SnapshotError::Invalid)?),
                })
            } else {
                None
            };
            JointKind::Concat(active)
        }
        1 => {
            let keyed = input.named_flag("keyed")?;
            let mode = match input.named_u8("zip_mode")? {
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
    PropertyKey::from_value(input.named_value("key")?).ok_or(SnapshotError::Invalid)
}
