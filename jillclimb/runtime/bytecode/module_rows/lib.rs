//! Validate static module declarations before linking can use them.
#![no_std]

use core::cmp::Ordering;
use core::convert::Infallible;

use jillclimb_errors::BytecodeError;
use jillclimb_flow::VerificationSlot;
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
                self.text(local)?;
                Ok(Group::Closed)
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

    // Keep one ordinal per keyed row, with a request scope only for
    // attributes. Local and export names each span the whole module.
    fn link(&mut self, slots: &mut [VerificationSlot]) -> Result<(), Fault<Infallible>> {
        let mut count = 0usize;
        let mut request = 0;
        for index in 0..self.image.sections.module_entries {
            self.work(1)?;
            let entry = self.entry(index)?;
            if matches!(entry, ModuleEntry::Request { .. }) {
                request = index;
            }
            if let Some((domain, _)) = key_of(entry)? {
                let scope = if domain == Domain::Attribute {
                    request
                } else {
                    0
                };
                *slots.get_mut(count).ok_or(Fault::Capacity)? =
                    VerificationSlot::module(index, scope);
                count = count.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        let rows = slots.get_mut(..count).ok_or(Fault::Capacity)?;
        jillclimb_index_sort::sort(rows, |row| Some(row), |a, b| self.compare(a, b))?;
        for pair in rows.array_windows::<2>() {
            let &[a, b] = pair;
            if self.compare(a, b)? == Ordering::Equal
                && !(is_var(self.entry(a.row().0)?) && is_var(self.entry(b.row().0)?))
            {
                return Err(Fault::Bytecode(BytecodeError::Module));
            }
        }
        // A local export can precede its declaration. Its target must
        // equal a well-formed local, even if its constant ID differs.
        for index in 0..self.image.sections.module_entries {
            self.work(1)?;
            if let ModuleEntry::Export { local, .. } = self.entry(index)? {
                self.require_local(rows, local)?;
            }
        }
        Ok(())
    }

    fn key(&self, row: VerificationSlot) -> Result<(Domain, u32, ConstantId), Fault<Infallible>> {
        let (ordinal, scope) = row.row();
        let (domain, name) = key_of(self.entry(ordinal)?)?.ok_or(Fault::InvalidState)?;
        Ok((domain, scope, name))
    }

    fn compare(
        &mut self,
        a: VerificationSlot,
        b: VerificationSlot,
    ) -> Result<Ordering, Fault<Infallible>> {
        self.work(1)?;
        let (d1, s1, id1) = self.key(a)?;
        let (d2, s2, id2) = self.key(b)?;
        match (d1, s1).cmp(&(d2, s2)) {
            Ordering::Equal => self.compare_text(id1, id2),
            order @ (Ordering::Less | Ordering::Greater) => Ok(order),
        }
    }

    fn require_local(
        &mut self,
        mut rows: &[VerificationSlot],
        local: ConstantId,
    ) -> Result<(), Fault<Infallible>> {
        while !rows.is_empty() {
            self.work(1)?;
            let (before, rest) = rows
                .split_at_checked(rows.len() >> 1)
                .ok_or(Fault::Capacity)?;
            let (&mid, after) = rest.split_first().ok_or(Fault::Capacity)?;
            let (domain, _, id) = self.key(mid)?;
            let order = if domain == Domain::Local {
                self.compare_text(local, id)?
            } else {
                Domain::Local.cmp(&domain)
            };
            match order {
                Ordering::Equal => return Ok(()),
                Ordering::Less => rows = before,
                Ordering::Greater => rows = after,
            }
        }
        Err(Fault::Bytecode(BytecodeError::Module))
    }

    fn compare_text(
        &mut self,
        left: ConstantId,
        right: ConstantId,
    ) -> Result<Ordering, Fault<Infallible>> {
        if left == right {
            return Ok(Ordering::Equal);
        }
        let left = self.text(left)?;
        let right = self.text(right)?;
        if left.len() != right.len() {
            return Ok(left.len().cmp(&right.len()));
        }
        let mut chunks = right.chunks(1024);
        for a in left.chunks(1024) {
            let b = chunks.next().ok_or(Fault::InvalidState)?;
            self.work(a.len())?;
            let order = a.cmp(b);
            if order != Ordering::Equal {
                return Ok(order);
            }
        }
        Ok(Ordering::Equal)
    }
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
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

/// Resolve identities separately from the structural row checks:
/// a binding may occur after the exports that refer to it.
pub fn link<H>(
    host: &H,
    budget: &mut Budget,
    image: &Image,
    bytes: &[u8],
    slots: &mut [VerificationSlot],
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
    .link(slots)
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
