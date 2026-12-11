//! Explicit authority for static and dynamic module requests.

#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::future::{Future, ready};
use core::pin::pin;

use jillclimb_bytecode::{
    BytecodeError, Constant, ConstantId, Goal, ModuleEntry, ModuleEntryId, Program,
};
use jillclimb_call::ErrorKind;
use jillclimb_import_permission::ImportHost;
use jillclimb_policy::{Budget, Capability, Fault, Host, Reservation, Resource, Stop};
use jillclimb_table::{LinkError, ModuleKey, ModuleSlot, Position, Table, attribute};

/// Only the selected loader may name a dependency. There is no implicit
/// search path, URL resolver or fallback. A key denotes one module within
/// this evaluation. Both storage views must expose the same stable slots.
pub trait ModuleLoader: Sync {
    type Error: Error + Send + 'static;
    type ModuleBuffer: AsRef<[ModuleSlot]> + AsMut<[ModuleSlot]> + Send;

    /// Keys that static requests may present to `resolve`. Keep this list
    /// fixed across loaders for the same host. Unknown keys cause a linking
    /// `SyntaxError`. A recognized key grants no access to any module.
    const STATIC_IMPORT_ATTRIBUTES: &'static [&'static str] = &[];

    /// Opt into sharing the live bindings of this module across graphs.
    /// The same identity must always select the same source and dependencies
    /// within the realm, including after restore. Choose distinct identities
    /// for distinct modules, even if their source bytes match. A fresh
    /// resolution still precedes each reuse.
    fn identity(&self, _key: ModuleKey) -> Option<jillclimb_value::ModuleIdentity> {
        None
    }

    fn module_buffer(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::ModuleBuffer, Self::Error>> + Send;

    /// Validate all attributes and the exact
    /// UTF-16 specifier before granting access. Pending requests must release
    /// their resources on drop and wake the executor on cancellation.
    fn resolve(
        &self,
        referrer: ModuleKey,
        request: ModuleRequest<'_>,
    ) -> impl Future<Output = Result<ModuleResolution, Self::Error>> + Send;

    /// Authorize a single dynamic load in the registry supplied for this
    /// job. Referrer code and specifiers are guest data, even after restore.
    /// A static resolver conveys no authority for dynamic imports.
    fn resolve_dynamic(
        &self,
        _request: DynamicRequest<'_>,
    ) -> impl Future<Output = Result<ModuleResolution, Self::Error>> + Send {
        ready(Ok(ModuleResolution::Denied))
    }
}

/// A denial is terminal. A loader may report a guest error such as a
/// syntax error encountered compiling a requested module.
#[derive(Clone, Copy, Debug)]
pub enum ModuleResolution {
    Module(ModuleKey),
    Denied,
    Rejected(ErrorKind),
}

/// Every dependency inherits the root's admission requirements.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Root {
    Entry(ModuleKey),
    Import(ModuleKey),
}

impl Root {
    pub const fn key(self) -> ModuleKey {
        match self {
            Self::Entry(key) | Self::Import(key) => key,
        }
    }

    pub fn check<E>(self, host: &impl ImportHost) -> Result<(), Fault<E>> {
        match self {
            Self::Entry(_) => Ok(()),
            Self::Import(_) => jillclimb_import_permission::require(host.imports()),
        }
    }
}

/// Borrowed only while the realm is exclusively held. The specifier may
/// contain unpaired surrogates. The referrer grants no host capabilities.
pub struct DynamicRequest<'a> {
    referrer: Program<&'a [u8]>,
    referrer_id: Option<ReferrerId>,
    specifier: &'a [u16],
    module_type: Option<&'a [u16]>,
}

impl<'a> DynamicRequest<'a> {
    pub const fn new(referrer: Program<&'a [u8]>, specifier: &'a [u16]) -> Self {
        Self {
            referrer,
            referrer_id: None,
            specifier,
            module_type: None,
        }
    }

    pub const fn with_type(mut self, value: &'a [u16]) -> Self {
        self.module_type = Some(value);
        self
    }

    pub const fn module_type(&self) -> Option<&[u16]> {
        self.module_type
    }

    pub const fn referrer(&self) -> &Program<&[u8]> {
        &self.referrer
    }

    /// Identity of the retained source in this running instance.
    /// Synthetic requests constructed with `new` have no identity.
    pub const fn referrer_id(&self) -> Option<ReferrerId> {
        self.referrer_id
    }

    pub const fn specifier(&self) -> &[u16] {
        self.specifier
    }
}

/// Compare only during one registry's lifetime in the same running instance.
/// This identifies guest data. It authenticates no source and grants no
/// authority. Discard associations on restore or when changing registries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReferrerId(u32);

/// Read-only decoded names. Attribute keys are sorted by UTF-16 code units.
pub struct ModuleRequest<'a> {
    program: Program<&'a [u8]>,
    specifier: ConstantId,
    attributes: &'a [ModuleSlot],
}

impl ModuleRequest<'_> {
    pub fn specifier(&self) -> Option<impl ExactSizeIterator<Item = u16> + Clone + '_> {
        self.text(self.specifier)
    }

    pub const fn attributes(&self) -> usize {
        self.attributes.len()
    }

    pub fn attribute(
        &self,
        index: usize,
    ) -> Option<(
        impl ExactSizeIterator<Item = u16> + Clone + '_,
        impl ExactSizeIterator<Item = u16> + Clone + '_,
    )> {
        let (key, value) = attribute(self.attributes.get(index)?)?;
        Some((self.text(key)?, self.text(value)?))
    }

    fn text(&self, id: ConstantId) -> Option<impl ExactSizeIterator<Item = u16> + Clone + '_> {
        let Constant::String(text) = self.program.constant(id)? else {
            return None;
        };
        self.program.text(text)
    }

    fn attributes_supported(
        &self,
        supported: &[&str],
        mut step: impl FnMut() -> Result<(), Fault<Infallible>>,
    ) -> Result<bool, Fault<Infallible>> {
        'attributes: for index in 0..self.attributes() {
            step()?;
            let (key, _) = self
                .attribute(index)
                .ok_or(Fault::Bytecode(BytecodeError::Module))?;
            'names: for name in supported {
                step()?;
                let mut expected = name.encode_utf16();
                for unit in key.clone() {
                    step()?;
                    if expected.next() != Some(unit) {
                        continue 'names;
                    }
                }
                if expected.next().is_none() {
                    continue 'attributes;
                }
            }
            return Ok(false);
        }
        Ok(true)
    }
}

/// Only an unresolved, admitted request may cross the asynchronous boundary.
/// Keep table access and attribute comparison out of the resolver poll.
enum Dependency<'a> {
    Loaded(ModuleKey),
    Resolve(ModuleRequest<'a>),
}

impl<'a> Dependency<'a> {
    fn prepare<H, B>(
        table: &'a mut Table<'_, H, B>,
        memory: &mut Budget,
        root: Root,
        at: Position,
        specifier: ConstantId,
        supported: &[&str],
    ) -> Result<Self, LinkError<H::Error>>
    where
        H: Host + ImportHost,
        B: AsRef<[u8]>,
    {
        attributes(table, memory, at)?;
        let request = ModuleRequest {
            program: table.program(at.key)?.borrowed().ok_or(Fault::Capacity)?,
            specifier,
            attributes: table.attributes(at)?,
        };
        // InnerModuleLoading checks supported keys before reusing an
        // existing request or asking the host to load a dependency.
        let known = request
            .attributes_supported(supported, || {
                memory
                    .spend(table.host, Resource::Fuel, 1)
                    .map_err(Stop::fault)
            })
            .map_err(Fault::widen)?;
        if !known {
            root.check(table.host)?;
            return Err(LinkError::Guest(ErrorKind::Syntax));
        }
        if let Some(key) = previous(table, memory, at, specifier)? {
            return Ok(Self::Loaded(key));
        }
        root.check(table.host)?;
        Ok(Self::Resolve(request))
    }
}

/// Suspend between graph entries. The table holds the per-module cursors
/// and parent links used by the depth-first walk.
struct Traversal {
    open: Option<ModuleKey>,
    current: Option<ModuleKey>,
    head: Option<ModuleKey>,
    tail: Option<ModuleKey>,
    count: usize,
}

impl Traversal {
    const fn new(root: ModuleKey) -> Self {
        Self {
            current: Some(root),
            open: None,
            head: None,
            tail: None,
            count: 0,
        }
    }

    /// Return one checked entry, closing completed modules in evaluation
    /// order. A back edge leaves the active module's parent unchanged.
    async fn advance<H, B>(
        &mut self,
        table: &mut Table<'_, H, B>,
        memory: &mut Reservation<'_>,
    ) -> Result<Option<(Position, ModuleEntry)>, Fault<H::Error>>
    where
        H: Host,
        B: AsRef<[u8]>,
    {
        let host = table.host;
        while let Some(key) = self.current {
            memory.charge_fuel(host, 1).await?;
            if !table.node(key)?.active {
                self.count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
                if table.node(key)?.instance.is_none() {
                    // Admit the reachable prefix before the next resolver
                    // call. Evaluation reuses the installed instances.
                    let program = table.program(key)?;
                    if program.options().goal != Goal::Module {
                        return Err(Fault::InvalidState);
                    }
                    program.admit(host, memory)?;
                    drop(memory.reserve(host, Resource::Modules, self.count)?);
                    let bytes = program.byte_len();
                    pin!(memory.memory(host, bytes))
                        .await
                        .map_err(Stop::fault)?;
                    memory.grow(host, bytes)?;
                }
                let node = table.node_mut(key)?;
                node.depth = self.count;
                node.ancestor = self.count;
                node.previous = self.open;
                node.active = true;
                self.open = Some(key);
            }

            let node = table.node(key)?;
            if node.cursor == node.entries {
                self.current = node.parent;
                if node.depth == node.ancestor {
                    // Every open descendant belongs to this component.
                    loop {
                        memory.charge_fuel(host, 1).await?;
                        let member = self.open.ok_or(Fault::InvalidState)?;
                        let item = table.node_mut(member)?;
                        self.open = item.previous.take();
                        item.cycle = Some(key);
                        if member == key {
                            break;
                        }
                    }
                } else {
                    let ancestor = node.ancestor;
                    let parent = table.node_mut(self.current.ok_or(Fault::InvalidState)?)?;
                    parent.ancestor = parent.ancestor.min(ancestor);
                }
                if let Some(last) = self.tail {
                    table.node_mut(last)?.next = Some(key);
                } else {
                    self.head = Some(key);
                }
                self.tail = Some(key);
                continue;
            }
            let at = Position {
                key,
                index: node.cursor,
            };
            let entry = table.entry(at)?;
            let cursor = at.index.checked_add(1).ok_or(Fault::Overflow)?;
            table.node_mut(key)?.cursor = cursor;
            return Ok(Some((at, entry)));
        }
        Ok(None)
    }

    fn record<H, B>(
        &mut self,
        table: &mut Table<'_, H, B>,
        at: Position,
        target: ModuleKey,
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
        B: AsRef<[u8]>,
    {
        table.row_mut(at)?.target = Some(target);
        table.node_mut(at.key)?.request = Some(target);
        if !table.node(target)?.active {
            table.node_mut(target)?.parent = Some(at.key);
            self.current = Some(target);
        } else if table.node(target)?.cycle.is_none() {
            let ancestor = table.node(target)?.ancestor;
            let parent = table.node_mut(at.key)?;
            parent.ancestor = parent.ancestor.min(ancestor);
        }
        Ok(())
    }
}

/// Attach the source index used by the instance's loaded-module table.
pub const fn identify_referrer(request: &mut DynamicRequest<'_>, index: u32) {
    request.referrer_id = Some(ReferrerId(index));
}

/// Inspect a static request when preparing a registry. Non-request rows
/// return None. This inspection grants no loading authority.
pub fn module_specifier<B>(
    program: &Program<B>,
    index: u32,
) -> Option<impl ExactSizeIterator<Item = u16> + Clone + '_>
where
    B: AsRef<[u8]>,
{
    let ModuleEntry::Request { specifier } = program.module_entry(ModuleEntryId(index))? else {
        return None;
    };
    let Constant::String(text) = program.constant(specifier)? else {
        return None;
    };
    program.text(text)
}

/// Discover dependencies in source order. Complete each DFS node once and
/// record the postorder for synchronous evaluation, even across cycles.
pub async fn load<H, B, L>(
    table: &mut Table<'_, H, B>,
    memory: &mut Reservation<'_>,
    root: Root,
    loader: &L,
) -> Result<ModuleKey, LinkError<H::Error>>
where
    H: Host + ImportHost,
    B: AsRef<[u8]>,
    L: ModuleLoader<Error = H::Error>,
{
    let host = table.host;
    let mut traversal = Traversal::new(root.key());
    loop {
        let step = pin!(traversal.advance(table, memory)).await?;
        let Some((at, entry)) = step else {
            break;
        };
        let key = at.key;
        if let ModuleEntry::Request { specifier } = entry {
            let input = Dependency::prepare(
                table,
                memory,
                root,
                at,
                specifier,
                L::STATIC_IMPORT_ATTRIBUTES,
            )?;
            let target = match input {
                Dependency::Loaded(key) => key,
                Dependency::Resolve(request) => {
                    let resolution =
                        pin!(memory.host_call(host, || loader.resolve(key, request))).await?;
                    root.check(host)?;
                    match resolution {
                        ModuleResolution::Module(key) => key,
                        ModuleResolution::Denied => {
                            return Err(Fault::MissingCapability(Capability::ModuleLoader).into());
                        }
                        ModuleResolution::Rejected(kind) => return Err(LinkError::Guest(kind)),
                    }
                }
            };
            traversal.record(table, at, target)?;
        } else if matches!(
            entry,
            ModuleEntry::Import { .. }
                | ModuleEntry::ImportNamespace { .. }
                | ModuleEntry::ExportFrom { .. }
                | ModuleEntry::ExportNamespace { .. }
                | ModuleEntry::ExportStar
        ) {
            let target = table.node(key)?.request.ok_or(Fault::InvalidState)?;
            table.row_mut(at)?.target = Some(target);
        }
    }
    traversal.head.ok_or(LinkError::Fault(Fault::InvalidState))
}

/// Recompute DFS using the granted edges. A module with a previous
/// evaluation has its cursor at the end and acts as a leaf.
pub async fn revisit<H, B>(
    table: &mut Table<'_, H, B>,
    memory: &mut Reservation<'_>,
    root: ModuleKey,
) -> Result<ModuleKey, Fault<H::Error>>
where
    H: Host,
    B: AsRef<[u8]>,
{
    let mut traversal = Traversal::new(root);
    loop {
        let step = pin!(traversal.advance(table, memory)).await?;
        let Some((at, entry)) = step else {
            break;
        };
        if matches!(entry, ModuleEntry::Request { .. }) {
            let target = table.target(at)?;
            traversal.record(table, at, target)?;
        }
    }
    traversal.head.ok_or(Fault::InvalidState)
}

/// Select the same dependency for equivalent requests from one referrer,
/// regardless of escape spelling and source order of attributes.
fn previous<H, B>(
    table: &Table<'_, H, B>,
    budget: &mut Budget,
    at: Position,
    source: ConstantId,
) -> Result<Option<ModuleKey>, Fault<H::Error>>
where
    H: Host,
    B: AsRef<[u8]>,
{
    let current = table.attributes(at)?;
    for index in 0..at.index {
        budget.charge(table.host, Resource::Fuel, 1)?;
        let earlier = Position { index, ..at };
        let ModuleEntry::Request { specifier } = table.entry(earlier)? else {
            continue;
        };
        let old = table.attributes(earlier)?;
        if old.len() != current.len()
            || !table
                .compare(budget, at.name(source), earlier.name(specifier))?
                .is_eq()
        {
            continue;
        }
        let mut equal = true;
        for (old, new) in old.iter().zip(current) {
            let (x, a) = attribute(old).ok_or(Fault::InvalidState)?;
            let (y, b) = attribute(new).ok_or(Fault::InvalidState)?;
            if !table.compare(budget, at.name(x), at.name(y))?.is_eq()
                || !table.compare(budget, at.name(a), at.name(b))?.is_eq()
            {
                equal = false;
                break;
            }
        }
        if equal {
            return Ok(Some(table.target(earlier)?));
        }
    }
    Ok(None)
}

/// Sort the request's contiguous attributes in scratch. The program retains
/// their source order. The verifier already rejected duplicate keys.
fn attributes<H, B>(
    table: &mut Table<'_, H, B>,
    budget: &mut Budget,
    at: Position,
) -> Result<(), Fault<H::Error>>
where
    H: Host,
    B: AsRef<[u8]>,
{
    let first = at.index.checked_add(1).ok_or(Fault::Overflow)?;
    let mut count = 0_usize;
    for index in first..table.node(at.key)?.entries {
        budget.charge(table.host, Resource::Fuel, 1)?;
        let mut pos = Position { index, ..at };
        let ModuleEntry::Attribute { key, value } = table.entry(pos)? else {
            break;
        };
        while pos.index > first {
            let prev = Position {
                index: pos.index.checked_sub(1).ok_or(Fault::InvalidState)?,
                ..at
            };
            let item = table.row(prev)?.attribute.ok_or(Fault::InvalidState)?;
            if table
                .compare(budget, at.name(key), at.name(item.0))?
                .is_gt()
            {
                break;
            }
            table.row_mut(pos)?.attribute = Some(item);
            pos = prev;
        }
        table.row_mut(pos)?.attribute = Some((key, value));
        count = count.checked_add(1).ok_or(Fault::Overflow)?;
    }
    table.row_mut(at)?.attributes = count;
    Ok(())
}
