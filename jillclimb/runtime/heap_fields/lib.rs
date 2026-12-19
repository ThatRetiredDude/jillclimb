//! Typed fields shared by ordinary, private, and internal heap records.
//! References remain unresolved until the heap validates all links.
#![no_std]

use core::num::NonZeroU32;

use jillclimb_policy::Host;
use jillclimb_private_element::{Member, PrivateDeclaration, PrivateElement, PrivateFunctions};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::ObjectId;

/// Public and private accessors store two optional references in the same order.
struct Accessors {
    get: Option<ObjectId>,
    set: Option<ObjectId>,
}

impl Accessors {
    fn read<H, R>(input: &mut Decoder<'_, H, R>) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        Ok(Self {
            get: read_index(input, "getter")?.map(ObjectId::new),
            set: read_index(input, "setter")?.map(ObjectId::new),
        })
    }

    fn write<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        write_index(out, "getter", self.get.map(ObjectId::index))?;
        write_index(out, "setter", self.set.map(ObjectId::index))
    }
}

pub fn write_member<H, W>(
    out: &mut Encoder<'_, H, W>,
    member: Member,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    let definition = matches!(member, Member::Definition(_));
    match member {
        Member::Own(PrivateElement::Field(value)) => {
            out.named_u8("member_kind", 0)?;
            out.named_value("value", value)
        }
        Member::Own(PrivateElement::Functions(f)) | Member::Definition(f) => {
            let (get, set) = match f {
                PrivateFunctions::Single(PrivateDeclaration::Method(function)) => {
                    out.named_u8("member_kind", if definition { 3 } else { 1 })?;
                    return out.named_u32("method_id", function.index());
                }
                PrivateFunctions::Single(PrivateDeclaration::Get(id)) => (Some(id), None),
                PrivateFunctions::Single(PrivateDeclaration::Set(id)) => (None, Some(id)),
                PrivateFunctions::Pair(pair) => (Some(pair.getter()), Some(pair.setter())),
            };
            out.named_u8("member_kind", if definition { 4 } else { 2 })?;
            Accessors { get, set }.write(out)
        }
        Member::Instance(origin) => {
            out.named_u8("member_kind", 5)?;
            out.named_u32("origin", origin.get())
        }
    }
}

pub fn read_member<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<Member, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    let member = match input.named_u8("member_kind")? {
        0 => Member::Own(PrivateElement::Field(input.named_value("value")?)),
        tag @ 1..=4 => {
            let element = if matches!(tag, 1 | 3) {
                PrivateFunctions::Single(PrivateDeclaration::Method(ObjectId::new(
                    input.named_u32("method_id")?,
                )))
            } else {
                let Accessors { get, set } = Accessors::read(input)?;
                PrivateFunctions::accessors(get, set).ok_or(SnapshotError::Invalid)?
            };
            if matches!(tag, 3 | 4) {
                Member::Definition(element)
            } else {
                Member::Own(PrivateElement::Functions(element))
            }
        }
        5 => Member::Instance(
            NonZeroU32::new(input.named_u32("origin")?).ok_or(SnapshotError::Invalid)?,
        ),
        _ => return Err(SnapshotError::Invalid),
    };
    Ok(member)
}

pub fn write_descriptor<H, W>(
    out: &mut Encoder<'_, H, W>,
    descriptor: Option<Descriptor>,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    out.named_flag("has_descriptor", descriptor.is_some())?;
    let Some(descriptor) = descriptor else {
        return Ok(());
    };
    out.named_flag("configurable", descriptor.configurable)?;
    out.named_flag("enumerable", descriptor.enumerable)?;
    match descriptor.kind {
        Kind::Data { value, writable } => {
            out.named_u8("descriptor_kind", 0)?;
            out.named_flag("writable", writable)?;
            out.named_value("value", value)
        }
        Kind::Accessor { get, set } => {
            out.named_u8("descriptor_kind", 1)?;
            Accessors { get, set }.write(out)
        }
    }
}

pub fn read_descriptor<H, R>(
    input: &mut Decoder<'_, H, R>,
) -> Result<Option<Descriptor>, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    if !input.named_flag("has_descriptor")? {
        return Ok(None);
    }
    let configurable = input.named_flag("configurable")?;
    let enumerable = input.named_flag("enumerable")?;
    let kind = match input.named_u8("descriptor_kind")? {
        0 => Kind::Data {
            writable: input.named_flag("writable")?,
            value: input.named_value("value")?,
        },
        1 => {
            let Accessors { get, set } = Accessors::read(input)?;
            Kind::Accessor { get, set }
        }
        _ => return Err(SnapshotError::Invalid),
    };
    Ok(Some(Descriptor {
        configurable,
        enumerable,
        kind,
    }))
}

pub fn write_index<H, W>(
    out: &mut Encoder<'_, H, W>,
    name: &'static str,
    index: Option<u32>,
) -> Result<(), SnapshotError<H::Error, W::Error>>
where
    H: Host,
    W: Writer,
{
    out.begin(name)?;
    out.named_flag("present", index.is_some())?;
    if let Some(index) = index {
        out.named_u32("id", index)?;
    }
    out.end()
}

pub fn read_index<H, R>(
    input: &mut Decoder<'_, H, R>,
    name: &'static str,
) -> Result<Option<u32>, SnapshotError<H::Error, R::Error>>
where
    H: Host,
    R: Reader,
{
    input.begin(name)?;
    let index = if input.named_flag("present")? {
        Some(input.named_u32("id")?)
    } else {
        None
    };
    input.end()?;
    Ok(index)
}
