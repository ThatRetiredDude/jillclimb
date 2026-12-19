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
    fn verify(&mut self) -> Result<bool, Fault<Infallible>> {
        let mut requests = false;
        let mut group = Group::Closed;
        for index in 0..self.image.sections().module_entries {
            self.budget.poll(self.host).map_err(Stop::fault)?;
            let entry = self.entry(index)?;
            group = self.validate(entry, group)?;
            requests |= matches!(entry, ModuleEntry::Request { .. });
            if let Some((domain, key)) = key_of(entry)? {
                if domain == Domain::Attribute {
                    self.text(key)?;
                } else {
                    self.name(key)?;
                }
            }
        }
        Ok(requests)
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
    fn link(
        &mut self,
        slots: &mut [VerificationSlot],
        legacy: &mut Option<usize>,
    ) -> Result<(), Fault<Infallible>> {
        let mut count = 0usize;
        let mut request = 0;
        for index in 0..self.image.sections().module_entries {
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
        let mut start = 0;
        let mut first = 0;
        for index in 1..count {
            let a = *rows
                .get(index.checked_sub(1).ok_or(Fault::Overflow)?)
                .ok_or(Fault::Capacity)?;
            let b = *rows.get(index).ok_or(Fault::Capacity)?;
            if self.compare(a, b)? == Ordering::Equal {
                if !(is_var(self.entry(a.row().0)?) && is_var(self.entry(b.row().0)?)) {
                    return Err(Fault::Bytecode(BytecodeError::Module));
                }
                if b.row().0 < rows.get(first).ok_or(Fault::Capacity)?.row().0 {
                    first = index;
                }
            } else {
                if legacy.is_some() {
                    self.record_first(rows.get_mut(start..index).ok_or(Fault::Capacity)?, first)?;
                }
                start = index;
                first = index;
            }
        }
        if legacy.is_some() {
            self.record_first(rows.get_mut(start..).ok_or(Fault::Capacity)?, first)?;
        }
        // A local export can precede its declaration. Its target must
        // equal a well-formed local, even if its constant ID differs.
        for index in 0..self.image.sections().module_entries {
            self.work(1)?;
            if let ModuleEntry::Export { local, .. } = self.entry(index)? {
                let matched = self.require_local(rows, local)?;
                if let Some(work) = *legacy {
                    *legacy = self.legacy_export(rows, matched, local, work)?;
                }
            }
        }
        if legacy.is_some() {
            self.legacy_rows(rows, legacy)?;
        }
        Ok(())
    }

    // The old forward scan stopped at the first declaration in source order.
    // Equal var bindings need not be in source order after the current sort.
    fn record_first(
        &mut self,
        rows: &mut [VerificationSlot],
        first: usize,
    ) -> Result<(), Fault<Infallible>> {
        let first = u32::try_from(first).map_err(|_| Fault::Overflow)?;
        for row in rows {
            self.budget.poll(self.host).map_err(Stop::fault)?;
            *row.access_mut() = first;
        }
        Ok(())
    }

    fn legacy_export(
        &self,
        rows: &mut [VerificationSlot],
        matched: VerificationSlot,
        local: ConstantId,
        work: usize,
    ) -> Result<Option<usize>, Fault<Infallible>> {
        let first = matched.access().ok_or(Fault::InvalidState)?;
        let row = rows
            .get_mut(usize::try_from(first).map_err(|_| Fault::Overflow)?)
            .ok_or(Fault::Capacity)?;
        let (index, aliases) = row.row();
        let size = self.text(local)?.len();
        let ordinal = usize::try_from(index).map_err(|_| Fault::Overflow)?;
        // The old verifier validated the local operand as UTF-16, visited
        // every row up to the match, and compared distinct IDs by spelling.
        let equal = if local == self.key(*row)?.2 { 0 } else { size };
        let work = work
            .checked_add(size >> 1)
            .and_then(|n| n.checked_add(ordinal))
            .and_then(|n| n.checked_add(1))
            .and_then(|n| n.checked_add(equal));
        // Locals have no attribute scope. Reuse that word to count scans
        // that also compared this local against all preceding locals.
        *row = VerificationSlot::module(index, aliases.checked_add(1).ok_or(Fault::Overflow)?);
        *row.access_mut() = first;
        Ok(work)
    }

    // Only the old writer becomes impossible if a quadratic charge
    // overflows. A v23 image from the indexed writer can still fit.
    fn legacy_rows(
        &mut self,
        mut rows: &mut [VerificationSlot],
        work: &mut Option<usize>,
    ) -> Result<(), Fault<Infallible>> {
        while let Some(&first) = rows.first() {
            let (domain, scope, name) = self.key(first)?;
            let size = self.text(name)?.len();
            let mut count = 0usize;
            for row in &mut *rows {
                self.budget.poll(self.host).map_err(Stop::fault)?;
                let (kind, group, id) = self.key(*row)?;
                if domain != kind
                    || (domain == Domain::Attribute && scope != group)
                    || self.text(id)?.len() != size
                {
                    break;
                }
                // Duplicate checks walked every earlier row, stopping at
                // the request itself for an attribute.
                let (index, _) = row.row();
                let start = if domain == Domain::Attribute {
                    scope
                } else {
                    0
                };
                let scanned = index.checked_sub(start).ok_or(Fault::Overflow)?;
                let scanned = usize::try_from(scanned).map_err(|_| Fault::Overflow)?;
                *work = work.and_then(|n| n.checked_add(scanned));
                let aliases = if domain == Domain::Local { group } else { 0 };
                *row = VerificationSlot::module(index, aliases);
                count = count.checked_add(1).ok_or(Fault::Overflow)?;
            }
            let (group, tail) = rows.split_at_mut_checked(count).ok_or(Fault::Capacity)?;
            self.legacy_comparisons(group, size, work)?;
            rows = tail;
        }
        Ok(())
    }

    // Each old comparison charged a 1024-byte block iff every preceding
    // block matched. Count earlier rows with the same prefix instead of
    // re-running a quadratic number of string comparisons.
    fn legacy_comparisons(
        &mut self,
        mut rows: &mut [VerificationSlot],
        size: usize,
        work: &mut Option<usize>,
    ) -> Result<(), Fault<Infallible>> {
        jillclimb_index_sort::sort(
            rows,
            |row| Some(row),
            |a, b| {
                self.budget.poll(self.host).map_err(Stop::fault)?;
                Ok::<_, Fault<Infallible>>(self.key(a)?.2.0.cmp(&self.key(b)?.2.0))
            },
        )?;
        // A repeated ID never inspected the text. Only var declarations
        // can repeat, and none after the first can be an export target.
        let mut repeated = Some(0usize);
        let mut last = None;
        let mut start = 0;
        for (index, row) in rows.iter().enumerate() {
            self.budget.poll(self.host).map_err(Stop::fault)?;
            let id = self.key(*row)?.2;
            if last != Some(id) {
                start = index;
                last = Some(id);
            }
            let earlier = index.checked_sub(start).ok_or(Fault::Overflow)?;
            repeated = repeated.and_then(|n| n.checked_add(earlier));
        }
        for offset in (0..size).step_by(1024) {
            jillclimb_index_sort::sort(
                rows,
                |row| Some(row),
                |a, b| {
                    self.budget.poll(self.host).map_err(Stop::fault)?;
                    Ok::<_, Fault<Infallible>>(
                        self.prefix(a, offset)?
                            .cmp(&self.prefix(b, offset)?)
                            .then(a.row().0.cmp(&b.row().0)),
                    )
                },
            )?;
            let mut pairs = Some(0usize);
            let mut previous = None;
            let mut begin = 0;
            let mut pending = None;
            let mut retained = 0usize;
            for index in 0..rows.len() {
                self.budget.poll(self.host).map_err(Stop::fault)?;
                let mut row = *rows.get(index).ok_or(Fault::Capacity)?;
                let current = self.prefix(row, offset)?;
                if previous != Some(current) {
                    begin = index;
                    previous = Some(current);
                }
                *row.access_mut() = u32::try_from(begin).map_err(|_| Fault::Overflow)?;
                // Drop singleton prefixes. A single long matching pair
                // must not keep unrelated overlapping text ranges active.
                if index == begin {
                    pending = Some(row);
                    continue;
                }
                for active in pending.take().into_iter().chain([row]) {
                    *rows.get_mut(retained).ok_or(Fault::Capacity)? = active;
                    retained = retained.checked_add(1).ok_or(Fault::Overflow)?;
                }
                let aliases = usize::try_from(row.row().1).map_err(|_| Fault::Overflow)?;
                let weight = aliases.checked_add(1).ok_or(Fault::Overflow)?;
                let earlier = index.checked_sub(begin).ok_or(Fault::Overflow)?;
                // Even before subtracting repeated IDs this count is
                // bounded by the old writer's per-row scan charges.
                pairs = pairs.and_then(|n| n.checked_add(earlier.checked_mul(weight)?));
            }
            // A long attribute key may be shared by many requests. Do
            // not visit its suffix when no pair still needs comparison.
            let distinct = pairs.and_then(|n| n.checked_sub(repeated?));
            if distinct == Some(0) {
                break;
            }
            rows = rows.get_mut(..retained).ok_or(Fault::Capacity)?;
            let bytes = size.checked_sub(offset).ok_or(Fault::Overflow)?.min(1024);
            *work = distinct
                .and_then(|n| n.checked_mul(bytes))
                .and_then(|n| n.checked_add((*work)?));
        }
        Ok(())
    }

    fn prefix(
        &self,
        row: VerificationSlot,
        offset: usize,
    ) -> Result<(Option<u32>, &'a [u8]), Fault<Infallible>> {
        let text = self.text(self.key(row)?.2)?;
        let block = text
            .get(offset.saturating_sub(1024)..offset)
            .ok_or(Fault::Capacity)?;
        Ok((row.access(), block))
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
    ) -> Result<VerificationSlot, Fault<Infallible>> {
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
                Ordering::Equal => return Ok(mid),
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
    legacy: &mut Option<usize>,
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
    .link(slots, legacy)
}

/// Return whether the verified declarations include a module request.
pub fn verify<H>(
    host: &H,
    budget: &mut Budget,
    image: &Image,
    bytes: &[u8],
) -> Result<bool, Fault<Infallible>>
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
