//! Validate static module declarations before linking can use them.
#![no_std]

use core::convert::Infallible;

use jillclimb_errors::BytecodeError;
use jillclimb_policy::{Budget, Cancellation, Fault, Resource, Stop};
use jillclimb_records::{
    Constant, ConstantId, Declaration, Encoding, Function, FunctionKind, ModuleEntry, ModuleEntryId,
};
use jillclimb_sections::Image;

/// Compare pool contents for name equality. Different constants can
/// designate equal strings. Meter every scan, including forward references.
struct ModuleVerifier<'a, H> {
    image: &'a Image,
    bytes: &'a [u8],
    host: &'a H,
    budget: &'a mut Budget,
}

impl<'a, H: Cancellation> ModuleVerifier<'a, H> {
    fn verify(&mut self) -> Result<(), Fault<Infallible>> {
        let mut group = Group::Closed;
        for index in 0..self.image.sections.module_entries {
            self.budget.poll(self.host).map_err(Stop::fault)?;
            let entry = self.entry(index)?;
            group = self.validate(entry, group)?;
            if let Some((domain, key)) = key_of(entry)? {
                if domain == Domain::Attribute {
                    self.text(key)?;
                } else {
                    self.name(key)?;
                }
                for previous in (0..index).rev() {
                    self.work(1)?;
                    let other = self.entry(previous)?;
                    if domain == Domain::Attribute
                        && !matches!(other, ModuleEntry::Attribute { .. })
                    {
                        break;
                    }
                    if let Some((kind, name)) = key_of(other)?
                        && domain == kind
                        && self.equal(key, name)?
                        && !(is_var(entry) && is_var(other))
                    {
                        return Err(Fault::Bytecode(BytecodeError::Module));
                    }
                }
            }
        }
        Ok(())
    }

    fn validate(&mut self, entry: ModuleEntry, group: Group) -> Result<Group, Fault<Infallible>> {
        match entry {
            ModuleEntry::Request { specifier } => {
                self.text(specifier)?;
                Ok(Group::Request)
            }
            ModuleEntry::Attribute { value, .. } => {
                self.text(value)?;
                if group != Group::Request {
                    return Err(Fault::Bytecode(BytecodeError::Module));
                }
                Ok(group)
            }
            ModuleEntry::Import { .. } | ModuleEntry::ImportNamespace { .. } => {
                if !matches!(group, Group::Request | Group::Imports) {
                    return Err(Fault::Bytecode(BytecodeError::Module));
                }
                if let ModuleEntry::Import { imported, .. } = entry {
                    self.name(imported)?;
                }
                Ok(Group::Imports)
            }
            ModuleEntry::ExportFrom { imported, .. } => {
                self.name(imported)?;
                if !matches!(group, Group::Request | Group::Exports) {
                    return Err(Fault::Bytecode(BytecodeError::Module));
                }
                Ok(Group::Exports)
            }
            ModuleEntry::ExportStar | ModuleEntry::ExportNamespace { .. } => {
                if group != Group::Request {
                    return Err(Fault::Bytecode(BytecodeError::Module));
                }
                Ok(Group::Closed)
            }
            ModuleEntry::Export { local, .. } => {
                self.name(local)?;
                for index in 0..self.image.sections.module_entries {
                    self.work(1)?;
                    if let Some((Domain::Local, name)) = key_of(self.entry(index)?)?
                        && self.equal(local, name)?
                    {
                        return Ok(Group::Closed);
                    }
                }
                Err(Fault::Bytecode(BytecodeError::Module))
            }
            ModuleEntry::Binding { kind, .. } => {
                if !matches!(
                    kind,
                    Declaration::Var | Declaration::Let | Declaration::Const
                ) {
                    return Err(Fault::Bytecode(BytecodeError::Module));
                }
                Ok(Group::Closed)
            }
            ModuleEntry::Function { function, .. } => {
                let range = self
                    .image
                    .function(function)
                    .ok_or(Fault::Bytecode(BytecodeError::Module))?;
                let body = self
                    .bytes
                    .get(range)
                    .and_then(Function::decode)
                    .ok_or(Fault::Bytecode(BytecodeError::Module))?;
                if !matches!(
                    body.kind,
                    FunctionKind::Normal
                        | FunctionKind::Async
                        | FunctionKind::Generator
                        | FunctionKind::AsyncGenerator
                ) {
                    return Err(Fault::Bytecode(BytecodeError::Module));
                }
                Ok(Group::Closed)
            }
            _ => Err(Fault::Bytecode(BytecodeError::Module)),
        }
    }

    fn entry(&self, index: u32) -> Result<ModuleEntry, Fault<Infallible>> {
        let range = self
            .image
            .module_entry(ModuleEntryId(index))
            .ok_or(Fault::Bytecode(BytecodeError::Module))?;
        self.bytes
            .get(range)
            .and_then(ModuleEntry::decode)
            .ok_or(Fault::Bytecode(BytecodeError::Encoding))
    }

    fn work(&mut self, amount: usize) -> Result<(), Fault<Infallible>> {
        self.budget
            .spend(self.host, Resource::VerifyWork, amount)
            .map_err(Stop::fault)
    }

    fn text(&self, id: ConstantId) -> Result<&'a [u8], Fault<Infallible>> {
        let slot = self
            .image
            .constant(id)
            .ok_or(Fault::Bytecode(BytecodeError::Module))?;
        let Some(Constant::String(text)) = self.bytes.get(slot).and_then(Constant::decode) else {
            return Err(Fault::Bytecode(BytecodeError::Module));
        };
        let range = self
            .image
            .text(text)
            .ok_or(Fault::Bytecode(BytecodeError::Module))?;
        self.bytes.get(range).ok_or(Fault::Capacity)
    }

    /// Export names are well-formed Unicode. Specifiers and attribute keys
    /// and values need only be strings.
    fn name(&mut self, id: ConstantId) -> Result<(), Fault<Infallible>> {
        let text = self.text(id)?;
        let (units, []) = text.as_chunks::<2>() else {
            return Err(Fault::Bytecode(BytecodeError::Module));
        };
        self.work(units.len())?;
        for ch in char::decode_utf16(units.iter().copied().map(u16::from_le_bytes)) {
            self.budget.poll(self.host).map_err(Stop::fault)?;
            if ch.is_err() {
                return Err(Fault::Bytecode(BytecodeError::Module));
            }
        }
        Ok(())
    }

    fn equal(&mut self, left: ConstantId, right: ConstantId) -> Result<bool, Fault<Infallible>> {
        if left == right {
            return Ok(true);
        }
        let left = self.text(left)?;
        let right = self.text(right)?;
        if left.len() != right.len() {
            return Ok(false);
        }
        let mut chunks = right.chunks(1024);
        for a in left.chunks(1024) {
            self.work(a.len())?;
            if Some(a) != chunks.next() {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Domain {
    Attribute,
    Local,
    Export,
}

#[derive(PartialEq)]
enum Group {
    Closed,
    Request,
    Imports,
    Exports,
}

pub fn verify<H>(
    host: &H,
    budget: &mut Budget,
    image: &Image,
    bytes: &[u8],
) -> Result<(), Fault<Infallible>>
where
    H: Cancellation,
{
    ModuleVerifier {
        host,
        budget,
        image,
        bytes,
    }
    .verify()
}

const fn is_var(entry: ModuleEntry) -> bool {
    matches!(
        entry,
        ModuleEntry::Binding {
            kind: Declaration::Var,
            ..
        }
    )
}

const fn key_of(entry: ModuleEntry) -> Result<Option<(Domain, ConstantId)>, Fault<Infallible>> {
    Ok(match entry {
        ModuleEntry::Request { .. } | ModuleEntry::ExportStar => None,
        ModuleEntry::Attribute { key, .. } => Some((Domain::Attribute, key)),
        ModuleEntry::Import { local, .. } | ModuleEntry::ImportNamespace { local } => {
            Some((Domain::Local, local))
        }
        ModuleEntry::Binding { name, .. } | ModuleEntry::Function { name, .. } => {
            Some((Domain::Local, name))
        }
        ModuleEntry::ExportFrom { exported, .. }
        | ModuleEntry::ExportNamespace { exported }
        | ModuleEntry::Export { exported, .. } => Some((Domain::Export, exported)),
        _ => return Err(Fault::Bytecode(BytecodeError::Module)),
    })
}
