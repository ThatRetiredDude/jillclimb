//! Bounded scratch shared while loading and linking a source-text module graph.

#![no_std]

use core::cmp::Ordering;

use jillclimb_bytecode::{Constant, ConstantId, ModuleEntry, ModuleEntryId, Program};
use jillclimb_call::ErrorKind;
use jillclimb_modules::Instance;
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_programs::CodeId;
use jillclimb_value::{ModuleIdentity, ObjectId};

/// An index into the immutable program list supplied for one evaluation.
/// Different keys denote different modules even when they share source text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModuleKey(pub u32);

/// Hosts provide initialized, exclusively owned scratch for one graph.
#[derive(Clone, Copy, Default)]
pub struct ModuleSlot(Slot);

pub enum LinkError<E> {
    Guest(ErrorKind),
    Fault(Fault<E>),
}

impl<E> From<Fault<E>> for LinkError<E> {
    fn from(value: Fault<E>) -> Self {
        Self::Fault(value)
    }
}

pub struct Table<'a, H, B> {
    pub host: &'a H,
    pub sources: &'a [Program<B>],
    pub slots: &'a mut [ModuleSlot],
}

impl<'a, H: Host, B: AsRef<[u8]>> Table<'a, H, B> {
    /// One header per registry key and one record per static declaration.
    pub fn capacity(
        host: &H,
        budget: &mut Budget,
        sources: &[Program<B>],
    ) -> Result<usize, Fault<H::Error>> {
        u32::try_from(sources.len()).map_err(|_| Fault::Overflow)?;
        let mut size = sources.len();
        for source in sources {
            budget.charge(host, Resource::Fuel, 1)?;
            let rows =
                usize::try_from(source.sections().module_entries).map_err(|_| Fault::Overflow)?;
            size = size.checked_add(rows).ok_or(Fault::Overflow)?;
        }
        Ok(size)
    }

    pub fn initialize(&mut self, budget: &mut Budget) -> Result<(), Fault<H::Error>> {
        let count = self.sources.len();
        let (nodes, rows) = self
            .slots
            .split_at_mut_checked(count)
            .ok_or(Fault::Capacity)?;
        let mut offset = count;
        for (slot, program) in nodes.iter_mut().zip(self.sources) {
            budget.check(self.host)?;
            let entries = program.sections().module_entries;
            slot.0 = Slot::Node(Node {
                offset,
                entries,
                ..Node::default()
            });
            let size = usize::try_from(entries).map_err(|_| Fault::Overflow)?;
            offset = offset.checked_add(size).ok_or(Fault::Overflow)?;
        }
        for slot in rows {
            budget.check(self.host)?;
            slot.0 = Slot::Row(Row::default());
        }
        if offset != self.slots.len() {
            return Err(Fault::Capacity);
        }
        Ok(())
    }

    pub fn program(&self, key: ModuleKey) -> Result<&'a Program<B>, Fault<H::Error>> {
        let i = usize::try_from(key.0).map_err(|_| Fault::Overflow)?;
        self.sources.get(i).ok_or(Fault::InvalidState)
    }

    pub fn entry(&self, at: Position) -> Result<ModuleEntry, Fault<H::Error>> {
        self.program(at.key)?
            .module_entry(ModuleEntryId(at.index))
            .ok_or(Fault::InvalidState)
    }

    pub fn node(&self, key: ModuleKey) -> Result<&Node, Fault<H::Error>> {
        let i = usize::try_from(key.0).map_err(|_| Fault::Overflow)?;
        let Some(ModuleSlot(Slot::Node(node))) = self.slots.get(i) else {
            return Err(Fault::InvalidState);
        };
        Ok(node)
    }

    pub fn node_mut(&mut self, key: ModuleKey) -> Result<&mut Node, Fault<H::Error>> {
        let i = usize::try_from(key.0).map_err(|_| Fault::Overflow)?;
        let Some(ModuleSlot(Slot::Node(node))) = self.slots.get_mut(i) else {
            return Err(Fault::InvalidState);
        };
        Ok(node)
    }

    /// Check both directions, even when two modules have identical
    /// images. The reverse set fits in the existing per-key scratch.
    pub async fn remember(
        &mut self,
        budget: &mut Budget,
        key: ModuleKey,
        code: CodeId,
    ) -> Result<(), Fault<H::Error>> {
        if let Some(known) = self.node(key)?.cached {
            return if code == known {
                Ok(())
            } else {
                Err(Fault::InvalidState)
            };
        }
        let count = u32::try_from(self.sources.len()).map_err(|_| Fault::Overflow)?;
        let start = code.0.checked_rem(count).ok_or(Fault::InvalidState)?;
        for index in (start..count).chain(0..start) {
            budget.charge_fuel(self.host, 1).await?;
            let slot = &mut self.node_mut(ModuleKey(index))?.assigned;
            match slot {
                Some(other) if *other == code => return Err(Fault::InvalidState),
                Some(_) => {}
                None => {
                    *slot = Some(code);
                    self.node_mut(key)?.cached = Some(code);
                    return Ok(());
                }
            }
        }
        Err(Fault::InvalidState)
    }

    fn offset(&self, at: Position) -> Result<usize, Fault<H::Error>> {
        let node = self.node(at.key)?;
        if at.index >= node.entries {
            return Err(Fault::InvalidState);
        }
        let i = usize::try_from(at.index).map_err(|_| Fault::Overflow)?;
        node.offset.checked_add(i).ok_or(Fault::Overflow)
    }

    pub fn row(&self, at: Position) -> Result<&Row, Fault<H::Error>> {
        let Some(ModuleSlot(Slot::Row(row))) = self.slots.get(self.offset(at)?) else {
            return Err(Fault::InvalidState);
        };
        Ok(row)
    }

    pub fn row_mut(&mut self, at: Position) -> Result<&mut Row, Fault<H::Error>> {
        let offset = self.offset(at)?;
        let Some(ModuleSlot(Slot::Row(row))) = self.slots.get_mut(offset) else {
            return Err(Fault::InvalidState);
        };
        Ok(row)
    }

    pub fn target(&self, at: Position) -> Result<ModuleKey, Fault<H::Error>> {
        self.row(at)?.target.ok_or(Fault::InvalidState)
    }

    /// An explicit exported name from a local, indirect or namespace entry.
    pub fn exported(&self, at: Position) -> Result<Option<Name>, Fault<H::Error>> {
        if let ModuleEntry::Export { exported, .. }
        | ModuleEntry::ExportFrom { exported, .. }
        | ModuleEntry::ExportNamespace { exported } = self.entry(at)?
        {
            return Ok(Some(at.name(exported)));
        }
        Ok(None)
    }

    pub fn attributes(&self, at: Position) -> Result<&[ModuleSlot], Fault<H::Error>> {
        let start = self.offset(at)?.checked_add(1).ok_or(Fault::Overflow)?;
        let count = self.row(at)?.attributes;
        let end = start.checked_add(count).ok_or(Fault::Overflow)?;
        self.slots.get(start..end).ok_or(Fault::InvalidState)
    }

    pub fn units(
        &self,
        name: Name,
    ) -> Result<impl ExactSizeIterator<Item = u16> + '_, Fault<H::Error>> {
        let program = self.program(name.key)?;
        let Some(Constant::String(text)) = program.constant(name.id) else {
            return Err(Fault::InvalidState);
        };
        program.text(text).ok_or(Fault::InvalidState)
    }

    /// Compare actual UTF-16 units, including escaped names from other
    /// programs. Constant IDs alone only have meaning in one program.
    pub async fn compare(
        &self,
        budget: &mut Budget,
        a: Name,
        b: Name,
    ) -> Result<Ordering, Fault<H::Error>> {
        budget.charge_fuel(self.host, 1).await?;
        if a == b {
            return Ok(Ordering::Equal);
        }
        let left = self.units(a)?;
        let right = self.units(b)?;
        let length = left.len().cmp(&right.len());
        for (x, y) in left.zip(right) {
            budget.charge_fuel(self.host, 1).await?;
            if x != y {
                return Ok(x.cmp(&y));
            }
        }
        Ok(length)
    }
}

#[derive(Clone, Copy, Default)]
enum Slot {
    #[default]
    Empty,
    Node(Node),
    Row(Row),
}

#[derive(Clone, Copy, Default)]
pub struct Node {
    offset: usize,
    pub entries: u32,
    pub active: bool,
    /// Discovery order and low link of each open component.
    pub depth: usize,
    pub ancestor: usize,
    /// Keep the DFS parent through evaluation to unwind a synchronous throw.
    pub parent: Option<ModuleKey>,
    pub cycle: Option<ModuleKey>,
    pub cursor: u32,
    /// Stack of open components, then pending star exports during linking.
    pub previous: Option<ModuleKey>,
    /// Next module in evaluation order.
    pub next: Option<ModuleKey>,
    /// Registration checks every authorized edge, even under a cached entry.
    pub linked_next: Option<ModuleKey>,
    pub request: Option<ModuleKey>,
    pub seen: usize,
    pub identity: Option<ModuleIdentity>,
    /// During a cached walk the same code must map to exactly one
    /// registry key, and conversely. Neither map survives this load.
    pub cached: Option<CodeId>,
    assigned: Option<CodeId>,
    pub reused: bool,
    pub instance: Option<Instance>,
    pub namespace: Option<ObjectId>,
    pub pending_namespace: Option<ModuleKey>,
}

#[derive(Clone, Copy, Default)]
pub struct Row {
    pub target: Option<ModuleKey>,
    pub attributes: usize,
    pub attribute: Option<(ConstantId, ConstantId)>,
    pub binding: Option<Binding>,
    pub seen: usize,
    pub previous: Option<Position>,
    pub next_name: Option<Position>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Binding {
    Local(Name),
    Namespace(ModuleKey),
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Name {
    pub key: ModuleKey,
    pub id: ConstantId,
}

#[derive(Clone, Copy)]
pub struct Position {
    pub key: ModuleKey,
    pub index: u32,
}

impl Position {
    pub const fn name(self, id: ConstantId) -> Name {
        Name { key: self.key, id }
    }
}

pub const fn attribute(slot: &ModuleSlot) -> Option<(ConstantId, ConstantId)> {
    let Slot::Row(row) = slot.0 else {
        return None;
    };
    row.attribute
}

pub fn retained(slots: &[ModuleSlot], key: ModuleKey) -> Option<&Node> {
    let Slot::Node(node) = &slots.get(usize::try_from(key.0).ok()?)?.0 else {
        return None;
    };
    Some(node)
}

pub fn dependency(slots: &[ModuleSlot], key: ModuleKey, index: u32) -> Option<ModuleKey> {
    let node = retained(slots, key)?;
    if index >= node.entries {
        return None;
    }
    let offset = node.offset.checked_add(usize::try_from(index).ok()?)?;
    let Slot::Row(row) = &slots.get(offset)?.0 else {
        return None;
    };
    row.target
}

pub fn instance(slot: &ModuleSlot) -> Option<(Instance, Option<ModuleKey>)> {
    let Slot::Node(node) = slot.0 else {
        return None;
    };
    Some((node.instance?, node.next))
}
