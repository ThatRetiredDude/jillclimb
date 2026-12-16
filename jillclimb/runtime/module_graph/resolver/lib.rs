//! Resolve named imports and re-exports without native or guest recursion.

#![no_std]

use core::cmp::Ordering;
use core::pin::pin;

use jillclimb_bytecode::ModuleEntry;
use jillclimb_call::ErrorKind;
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_table::{Binding, LinkError, ModuleKey, Name, Position, Table};

#[derive(Default)]
pub struct Search {
    epoch: usize,
}

impl Search {
    fn advance<E>(&mut self) -> Result<usize, Fault<E>> {
        self.epoch = self.epoch.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(self.epoch)
    }

    /// Collect one module's explicit and star-propagated names in decreasing
    /// UTF-16 order. Resolve each name separately to discard ambiguity.
    /// Only one list is live at a time, even for circular namespace exports.
    pub async fn names<H, B>(
        &mut self,
        table: &mut Table<'_, H, B>,
        budget: &mut Budget,
        root: ModuleKey,
    ) -> Result<Option<Position>, Fault<H::Error>>
    where
        H: Host,
        B: AsRef<[u8]>,
    {
        let scan = self.advance()?;
        let mut names = None;
        let node = table.node_mut(root)?;
        node.seen = scan;
        node.previous = None;
        let mut next = Some(root);
        while let Some(key) = next {
            budget.charge_fuel(table.host, 1).await?;
            next = table.node(key)?.previous;
            for index in 0..table.node(key)?.entries {
                budget.charge_fuel(table.host, 1).await?;
                let at = Position { key, index };
                if let Some(name) = table.exported(at)? {
                    if key == root || !table.units(name)?.eq("default".encode_utf16()) {
                        pin!(insert_name(table, budget, &mut names, at, name)).await?;
                    }
                } else if let ModuleEntry::ExportStar = table.entry(at)? {
                    let target = table.target(at)?;
                    let child = table.node_mut(target)?;
                    if child.seen != scan {
                        child.seen = scan;
                        child.previous = next;
                        next = Some(target);
                    }
                }
            }
        }
        Ok(names)
    }

    /// An explicit export cuts off all stars. Following the remaining
    /// edges can reach zero, one or multiple distinct terminal bindings.
    /// Stars preserve the name, so one pending slot per module suffices
    /// until an explicit re-export redirects to a possibly different name.
    /// Each such redirection is fixed by its declaration and visited once
    /// per resolution, even in a cycle that renames on every edge.
    pub async fn resolve<H, B>(
        &mut self,
        table: &mut Table<'_, H, B>,
        budget: &mut Budget,
        root: ModuleKey,
        name: Name,
    ) -> Result<Resolution, Fault<H::Error>>
    where
        H: Host,
        B: AsRef<[u8]>,
    {
        let query = self.advance()?;
        let mut redirects = None;
        let mut next = Some((root, name));
        let mut result = None;
        while let Some((module, name)) = next.take() {
            let scan = self.advance()?;
            budget.charge_fuel(table.host, 1).await?;
            let default = table.units(name)?.eq("default".encode_utf16());
            let mut stars = Some(module);
            let node = table.node_mut(module)?;
            node.seen = scan;
            node.previous = None;
            while let Some(key) = stars {
                budget.charge_fuel(table.host, 1).await?;
                stars = table.node(key)?.previous;
                let export = pin!(explicit(table, budget, key, name)).await?;
                match export {
                    Some(Export::Direct(value)) => {
                        if let Some(other) = result
                            && value != other
                        {
                            return Ok(Resolution::Ambiguous);
                        }
                        result = Some(value);
                    }
                    Some(Export::Redirect(at)) => {
                        let row = table.row_mut(at)?;
                        if row.seen != query {
                            row.seen = query;
                            row.previous = redirects;
                            redirects = Some(at);
                        }
                    }
                    None => {
                        if !default {
                            for index in 0..table.node(key)?.entries {
                                budget.charge_fuel(table.host, 1).await?;
                                let at = Position { key, index };
                                if let ModuleEntry::ExportStar = table.entry(at)? {
                                    let target = table.target(at)?;
                                    let child = table.node_mut(target)?;
                                    if child.seen != scan {
                                        child.seen = scan;
                                        child.previous = stars;
                                        stars = Some(target);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(at) = redirects {
                redirects = table.row(at)?.previous;
                let (ModuleEntry::Import { imported, .. }
                | ModuleEntry::ExportFrom { imported, .. }) = table.entry(at)?
                else {
                    return Err(Fault::InvalidState);
                };
                next = Some((table.target(at)?, at.name(imported)));
            }
        }
        Ok(if let Some(value) = result {
            Resolution::Binding(value)
        } else {
            Resolution::Missing
        })
    }
}

pub enum Resolution {
    Missing,
    Binding(Binding),
    Ambiguous,
}

enum Export {
    Direct(Binding),
    Redirect(Position),
}

/// Resolve every explicit reference before publishing any module state.
/// Ambiguity from a star alone is allowed until the name is requested.
/// Each import can search the entire graph, so even an individual lookup
/// must park at its current row or UTF-16 unit when credit runs out.
pub async fn validate<H, B>(
    table: &mut Table<'_, H, B>,
    budget: &mut Budget,
    first: ModuleKey,
) -> Result<Search, LinkError<H::Error>>
where
    H: Host,
    B: AsRef<[u8]>,
{
    let mut search = Search::default();
    let mut next = Some(first);
    while let Some(key) = next {
        budget.charge_fuel(table.host, 1).await?;
        next = table.node(key)?.next;
        for index in 0..table.node(key)?.entries {
            budget.charge_fuel(table.host, 1).await?;
            let at = Position { key, index };
            let entry = table.entry(at)?;
            if let ModuleEntry::ImportNamespace { .. } = entry {
                let target = table.target(at)?;
                table.row_mut(at)?.binding = Some(Binding::Namespace(target));
            }
            if let ModuleEntry::Import { imported, .. } | ModuleEntry::ExportFrom { imported, .. } =
                entry
            {
                let target = table.target(at)?;
                let resolved =
                    pin!(search.resolve(table, budget, target, at.name(imported))).await?;
                let Resolution::Binding(binding) = resolved else {
                    return Err(LinkError::Guest(ErrorKind::Syntax));
                };
                if matches!(entry, ModuleEntry::Import { .. }) {
                    table.row_mut(at)?.binding = Some(binding);
                }
            }
        }
    }
    Ok(search)
}

async fn insert_name<H, B>(
    table: &mut Table<'_, H, B>,
    budget: &mut Budget,
    first: &mut Option<Position>,
    position: Position,
    name: Name,
) -> Result<(), Fault<H::Error>>
where
    H: Host,
    B: AsRef<[u8]>,
{
    let mut previous = None;
    let mut next = *first;
    while let Some(at) = next {
        let other = table.exported(at)?.ok_or(Fault::InvalidState)?;
        match table.compare(budget, name, other).await? {
            Ordering::Equal => return Ok(()),
            Ordering::Greater => break,
            Ordering::Less => {
                previous = Some(at);
                next = table.row(at)?.next_name;
            }
        }
    }
    table.row_mut(position)?.next_name = next;
    if let Some(prior) = previous {
        table.row_mut(prior)?.next_name = Some(position);
    } else {
        *first = Some(position);
    }
    Ok(())
}

async fn explicit<H, B>(
    table: &Table<'_, H, B>,
    budget: &mut Budget,
    key: ModuleKey,
    name: Name,
) -> Result<Option<Export>, Fault<H::Error>>
where
    H: Host,
    B: AsRef<[u8]>,
{
    for index in 0..table.node(key)?.entries {
        budget.charge_fuel(table.host, 1).await?;
        let at = Position { key, index };
        let entry = table.entry(at)?;
        let Some(exported) = table.exported(at)? else {
            continue;
        };
        if table.compare(budget, name, exported).await?.is_eq() {
            if let ModuleEntry::Export { local, .. } = entry {
                return Ok(Some(
                    pin!(local_export(table, budget, at.name(local))).await?,
                ));
            }
            if matches!(entry, ModuleEntry::ExportNamespace { .. }) {
                return Ok(Some(Export::Direct(Binding::Namespace(table.target(at)?))));
            }
            return Ok(Some(Export::Redirect(at)));
        }
    }
    Ok(None)
}

/// Re-exporting an import resolves to its origin, including a namespace.
/// Choose the first declaration for repeated var bindings so the same local
/// reached through several aliases always has one canonical identity.
async fn local_export<H, B>(
    table: &Table<'_, H, B>,
    budget: &mut Budget,
    local: Name,
) -> Result<Export, Fault<H::Error>>
where
    H: Host,
    B: AsRef<[u8]>,
{
    let key = local.key;
    for index in 0..table.node(key)?.entries {
        budget.charge_fuel(table.host, 1).await?;
        let at = Position { key, index };
        let entry = table.entry(at)?;
        let (ModuleEntry::Import { local: name, .. }
        | ModuleEntry::ImportNamespace { local: name }
        | ModuleEntry::Binding { name, .. }
        | ModuleEntry::Function { name, .. }) = entry
        else {
            continue;
        };
        let declared = at.name(name);
        if table.compare(budget, declared, local).await?.is_eq() {
            if matches!(entry, ModuleEntry::Import { .. }) {
                return Ok(Export::Redirect(at));
            }
            if matches!(entry, ModuleEntry::ImportNamespace { .. }) {
                return Ok(Export::Direct(Binding::Namespace(table.target(at)?)));
            }
            return Ok(Export::Direct(Binding::Local(declared)));
        }
    }
    Err(Fault::InvalidState)
}
