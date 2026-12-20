//! Explicit authority for static and dynamic module requests.

#![no_std]

use core::error::Error;
use core::future::{Future, ready};
use core::pin::pin;

use jillclimb_bytecode::{
    BytecodeError, Constant, ConstantId, ModuleEntry, ModuleEntryId, Program, TopLevel,
};
use jillclimb_call::ErrorKind;
use jillclimb_policy::{Budget, Capability, Fault, Host, Reservation};
use jillclimb_programs::{CodeId, ProgramHost, Programs, Referrer};
use jillclimb_table::{
    LinkError, LinkFailure, LinkReason, ModuleKey, ModuleSlot, Position, RequestInput, Table, Walk,
    attribute,
};

pub use jillclimb_programs::ReferrerId;
pub use jillclimb_table::revisit;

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

    pub const fn retained(source: Referrer<'a>, specifier: &'a [u16]) -> Self {
        let (id, referrer) = source.into_parts();
        Self {
            referrer_id: Some(id),
            ..Self::new(referrer, specifier)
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

/// Read-only decoded names. Attribute keys are sorted by UTF-16 code units.
pub struct ModuleRequest<'a> {
    program: TopLevel<&'a [u8]>,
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

    async fn unsupported_attribute<H, B>(
        &self,
        input: &mut RequestInput<'_, '_, H, B>,
        supported: &[&str],
    ) -> Result<Option<ConstantId>, Fault<H::Error>>
    where
        H: Host,
        B: AsRef<[u8]>,
    {
        'attributes: for index in 0..self.attributes() {
            input.step().await?;
            let (key, _) = self
                .attribute(index)
                .ok_or(Fault::Bytecode(BytecodeError::Module))?;
            'names: for name in supported {
                input.step().await?;
                let mut expected = name.encode_utf16();
                for unit in key.clone() {
                    input.step().await?;
                    if expected.next() != Some(unit) {
                        continue 'names;
                    }
                }
                if expected.next().is_none() {
                    continue 'attributes;
                }
            }
            let (id, _) = attribute(self.attributes.get(index).ok_or(Fault::InvalidState)?)
                .ok_or(Fault::Bytecode(BytecodeError::Module))?;
            return Ok(Some(id));
        }
        Ok(None)
    }
}

/// Only an unresolved, admitted request may cross the asynchronous boundary.
/// Keep table access and attribute comparison out of the resolver poll.
enum Dependency<'a> {
    Loaded(ModuleKey),
    Resolve(ModuleRequest<'a>),
}

impl<'a> Dependency<'a> {
    async fn prepare<H, B>(
        input: &mut RequestInput<'a, '_, H, B>,
        supported: &[&str],
    ) -> Result<Self, LinkError<H::Error>>
    where
        H: Host,
        B: AsRef<[u8]>,
    {
        let (table, at, specifier) = input.request();
        let request = ModuleRequest {
            program: table.program(at.key)?.borrowed().ok_or(Fault::Capacity)?,
            specifier,
            attributes: table.attributes(at)?,
        };
        // InnerModuleLoading checks supported keys before reusing an
        // existing request or asking the host to load a dependency.
        if let Some(key) = pin!(request.unsupported_attribute(input, supported)).await? {
            return Err(LinkError::Guest(LinkFailure::Dependency {
                referrer: at.key,
                specifier,
                reason: LinkReason::UnsupportedAttribute(key),
            }));
        }
        if let Some(key) = pin!(previous(input)).await? {
            return Ok(Self::Loaded(key));
        }
        Ok(Self::Resolve(request))
    }
}

/// Keep the loader that granted the root for the entire static traversal.
pub struct Traversal<'a, 't, 'm, H: Host, B, L> {
    walk: Walk<'a, 't, 'm, H, B>,
    loader: &'a L,
}

impl<'a, 't, 'm, H, B, L> Traversal<'a, 't, 'm, H, B, L>
where
    H: Host,
    B: AsRef<[u8]>,
    L: ModuleLoader<Error = H::Error>,
{
    pub fn new(
        root: ModuleKey,
        table: &'a mut Table<'t, H, B>,
        memory: &'a mut Reservation<'m>,
        loader: &'a L,
    ) -> Result<Self, Fault<H::Error>> {
        Ok(Self {
            walk: Walk::new(root, table, memory)?,
            loader,
        })
    }

    pub fn target(&self, at: Position) -> Result<ModuleKey, Fault<H::Error>> {
        self.walk.target(at)
    }

    pub fn first(self) -> Result<ModuleKey, Fault<H::Error>> {
        self.walk.first()
    }

    /// Yield each granted request before traversing its target. A cached
    /// graph must check the grant before exposing further requests.
    pub async fn resolve_next(
        &mut self,
    ) -> Result<Option<(Position, ModuleKey)>, LinkError<H::Error>> {
        let loader = self.loader;
        let Some((at, mut pending)) = pin!(self.walk.pending()).await? else {
            return Ok(None);
        };
        let key = at.key;
        let mut input = pending.input();
        let dependency = pin!(Dependency::prepare(&mut input, L::STATIC_IMPORT_ATTRIBUTES)).await?;
        let target = match dependency {
            Dependency::Loaded(key) => key,
            Dependency::Resolve(request) => {
                let specifier = request.specifier;
                let resolution = pin!(input.host_call(|| loader.resolve(key, request))).await?;
                match resolution {
                    ModuleResolution::Module(key) => key,
                    ModuleResolution::Denied => {
                        return Err(Fault::MissingCapability(Capability::ModuleLoader).into());
                    }
                    ModuleResolution::Rejected(kind) => {
                        return Err(LinkError::Guest(LinkFailure::Dependency {
                            referrer: key,
                            specifier,
                            reason: LinkReason::Rejected(kind),
                        }));
                    }
                }
            }
        };
        pending.grant(target)?;
        Ok(Some((at, target)))
    }
}

/// Check the entire reachable graph against the saved root. Accept raw
/// scratch so that no previously advanced cursor can skip an edge.
pub struct CachedRoot<'a, B, L> {
    pub key: ModuleKey,
    pub code: CodeId,
    pub sources: &'a [TopLevel<B>],
    pub loader: &'a L,
}

impl<B: AsRef<[u8]>, L: ModuleLoader> CachedRoot<'_, B, L> {
    pub async fn check<H>(
        self,
        host: &H,
        memory: &mut Reservation<'_>,
        slots: &mut [ModuleSlot],
        programs: &Programs<H>,
        mut edge: impl FnMut(&mut Budget, CodeId, u32) -> Result<Option<CodeId>, Fault<H::Error>>,
    ) -> Result<(), LinkError<H::Error>>
    where
        H: ProgramHost<Error = L::Error>,
    {
        let mut table =
            Table::cached(host, memory, self.sources, slots, self.key, self.code).await?;
        let mut traversal = Traversal::new(self.key, &mut table, memory, self.loader)?;
        loop {
            let next = pin!(traversal.resolve_next()).await?;
            let Some((at, _)) = next else { break };
            traversal
                .walk
                .check_edge(at, programs, &mut edge, |key| {
                    traversal.loader.identity(key)
                })
                .await?;
        }
        Ok(())
    }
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

/// Select the same dependency for equivalent requests from one referrer,
/// regardless of escape spelling and source order of attributes.
async fn previous<H, B>(
    input: &mut RequestInput<'_, '_, H, B>,
) -> Result<Option<ModuleKey>, Fault<H::Error>>
where
    H: Host,
    B: AsRef<[u8]>,
{
    let (table, at, source) = input.request();
    let current = table.attributes(at)?;
    for index in 0..at.index {
        input.step().await?;
        let earlier = Position { index, ..at };
        let ModuleEntry::Request { specifier } = table.entry(earlier)? else {
            continue;
        };
        let old = table.attributes(earlier)?;
        if old.len() != current.len()
            || !input
                .compare(at.name(source), earlier.name(specifier))
                .await?
                .is_eq()
        {
            continue;
        }
        let mut equal = true;
        for (old, new) in old.iter().zip(current) {
            let (x, a) = attribute(old).ok_or(Fault::InvalidState)?;
            let (y, b) = attribute(new).ok_or(Fault::InvalidState)?;
            if !input.compare(at.name(x), at.name(y)).await?.is_eq()
                || !input.compare(at.name(a), at.name(b)).await?.is_eq()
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
