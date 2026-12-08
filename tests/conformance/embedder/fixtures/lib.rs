//! In-memory, same-directory module registry for one test execution.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::io;
use std::pin::pin;
use std::sync::OnceLock;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Budget, CompileError, CompileOptions, DynamicRequest, ErrorKind, ExecutionError, Fault, Goal,
    ModuleError, ModuleKey, ModuleLoader, ModuleRequest, ModuleResolution, ModuleSlot, Policy,
    Program, Realm, ReferrerId, Resource, Runtime, Value, compile, module_specifier,
};

/// Only explicitly supplied names can resolve. The root itself is a
/// valid dependency when compiled with the module goal.
pub struct Fixtures<'a> {
    root: &'a str,
    files: Vec<File<'a>>,
}

impl<'a> Fixtures<'a> {
    pub fn new(root: &'a str) -> io::Result<Self> {
        basename(root)?;
        Ok(Self {
            root,
            files: Vec::new(),
        })
    }

    pub fn add(&mut self, name: &'a str, bytes: &'a [u8]) -> io::Result<()> {
        basename(name)?;
        if name == self.root || self.files.iter().any(|file| file.name == name) {
            return Err(io::Error::other("ambiguous module identity"));
        }
        self.files.try_reserve(1).map_err(io::Error::other)?;
        self.files.push(File {
            name,
            bytes,
            resolution: None,
        });
        Ok(())
    }

    /// Execute one closed, static-only graph. Its caller supplies named
    /// source modules, including names with no file extension.
    pub fn execute<H>(
        self,
        realm: &Realm<'_, H>,
        root: Program<Vec<u8>>,
        policy: &Policy,
    ) -> Result<Value, ModuleError<TryReserveError>>
    where
        H: Runtime<Error = TryReserveError>,
    {
        Registry::new(self, policy, Scope::Static).execute(realm, root)
    }

    pub fn has_files(&self) -> bool {
        !self.files.is_empty()
    }

    /// Freeze the supplied names and bind all graph claims to one realm.
    /// Queuing an import requires a separate grant from the runtime.
    pub fn requests<'h, H>(self, realm: &'a Realm<'h, H>, policy: &Policy) -> Requests<'a, 'h, H>
    where
        H: Runtime<Error = TryReserveError>,
    {
        Requests {
            realm,
            registry: Registry::new(self, policy, Scope::Test262),
        }
    }
}

/// Referrer identities remain meaningful only for this live instance.
/// The loader and registry cannot be transferred to a different realm.
pub struct Requests<'a, 'h, H: Runtime> {
    realm: &'a Realm<'h, H>,
    registry: Registry<'a>,
}

impl<H: Runtime<Error = TryReserveError>> Requests<'_, '_, H> {
    pub fn execute(
        &mut self,
        root: Program<Vec<u8>>,
    ) -> Result<Value, ModuleError<TryReserveError>> {
        self.registry.execute(self.realm, root)
    }

    /// Prepare only dependencies of the next authorized request. The
    /// actual loader call repeats the exact name check before granting it.
    pub fn drain(&mut self) -> Result<(), ExecutionError<TryReserveError>> {
        run(pin!(self.ready_jobs()))
    }

    /// Keep the mutually exclusive job futures in one pinned frame.
    async fn ready_jobs(&mut self) -> Result<(), ExecutionError<TryReserveError>> {
        let registry = &mut self.registry;
        loop {
            let pending = self
                .realm
                .pending_module(|request| registry.target(request.specifier().iter().copied()))?;
            if let Some(target) = pending {
                if let Target::File(index) = target {
                    let start = registry.programs.len();
                    registry.prepare(index)?;
                    registry.discover(start)?;
                }
                if !pin!(self.realm.run_next_module_job(&registry.programs, registry)).await? {
                    return Err(Fault::InvalidState.into());
                }
            } else if !pin!(self.realm.run_next_job()).await? {
                return Ok(());
            }
        }
    }
}

struct Registry<'a> {
    fixtures: Fixtures<'a>,
    scope: Scope,
    root_key: Option<ModuleKey>,
    programs: Vec<Program<Vec<u8>>>,
    owners: Vec<OnceLock<Graph>>,
    budget: Budget,
}

impl<'a> Registry<'a> {
    fn new(fixtures: Fixtures<'a>, policy: &Policy, scope: Scope) -> Self {
        Self {
            fixtures,
            scope,
            root_key: None,
            programs: Vec::new(),
            owners: Vec::new(),
            budget: Budget::new(policy),
        }
    }

    /// Inspect verified static requests and compile reachable source
    /// modules exactly once. The interpreter determines link order and
    /// whether to report a particular dependency's syntax error.
    fn execute<H>(
        &mut self,
        realm: &Realm<'_, H>,
        root: Program<Vec<u8>>,
    ) -> Result<Value, ModuleError<TryReserveError>>
    where
        H: Runtime<Error = TryReserveError>,
    {
        if self.root_key.is_some() || root.options().goal != Goal::Module {
            return Err(Fault::InvalidState.into());
        }
        let start = self.programs.len();
        let key = self.retain(root)?;
        self.owner(key)
            .ok_or(Fault::InvalidState)?
            .set(Graph::Entry)
            .map_err(|_| Fault::InvalidState)?;
        self.root_key = Some(key);
        self.discover(start)?;
        run(pin!(realm.execute_module(key, &self.programs, self)))
    }

    /// Stable registry keys distinguish even byte-identical named files.
    /// Looking up a name never compiles code or touches the filesystem.
    fn target(&self, name: impl Iterator<Item = u16> + Clone) -> Target {
        if let Some(key) = self.root_key
            && matches(name.clone(), self.fixtures.root)
        {
            return Target::Ready(ModuleResolution::Module(key));
        }
        for (index, file) in self.fixtures.files.iter().enumerate() {
            if matches(name.clone(), file.name) {
                return match file.resolution {
                    Some(result) => Target::Ready(result),
                    None => Target::File(index),
                };
            }
        }
        Target::Ready(ModuleResolution::Denied)
    }

    /// Scan only the newly appended suffix. A cycle back to a prepared
    /// file or the module root retains its key without appending work.
    fn discover(&mut self, mut index: usize) -> Result<(), Fault<TryReserveError>> {
        while index < self.programs.len() {
            for row in 0..self.programs[index].sections().module_entries {
                let target =
                    module_specifier(&self.programs[index], row).map(|name| self.target(name));
                if let Some(Target::File(index)) = target {
                    self.prepare(index)?;
                }
            }
            index += 1;
        }
        Ok(())
    }

    fn prepare(&mut self, index: usize) -> Result<(), Fault<TryReserveError>> {
        let file = &self.fixtures.files[index];
        // TODO(anp) Accept typed data only through a data-module entry point.
        let source_module = match self.scope {
            Scope::Static => !file.name.ends_with(".json"),
            Scope::Test262 => file.name.ends_with(".js"),
        };
        let resolution = if !source_module {
            ModuleResolution::Denied
        } else if let Ok(source) = str::from_utf8(file.bytes) {
            let options = CompileOptions {
                goal: Goal::Module,
                ..CompileOptions::default()
            };
            match run(compile(&Local, source, options, self.budget.policy())) {
                Ok(program) => ModuleResolution::Module(self.retain(program)?),
                Err(CompileError::Syntax { .. }) => ModuleResolution::Rejected(ErrorKind::Syntax),
                Err(CompileError::Fault(Fault::Unsupported)) => ModuleResolution::Denied,
                Err(CompileError::Fault(error)) => return Err(error),
            }
        } else {
            ModuleResolution::Denied
        };
        self.fixtures.files[index].resolution = Some(resolution);
        Ok(())
    }

    fn retain(&mut self, program: Program<Vec<u8>>) -> Result<ModuleKey, Fault<TryReserveError>> {
        let bytes = program
            .byte_len()
            .checked_add(size_of_val(&program))
            .and_then(|n| n.checked_add(size_of::<OnceLock<Graph>>()))
            .ok_or(Fault::Overflow)?;
        let mut modules = self.budget.reserve(&Local, Resource::Modules, 1)?;
        let memory = modules.reserve(&Local, Resource::MemoryBytes, bytes)?;
        let key = u32::try_from(self.programs.len()).map_err(|_| Fault::Overflow)?;
        self.programs.try_reserve(1).map_err(Fault::Host)?;
        self.owners.try_reserve(1).map_err(Fault::Host)?;
        self.programs.push(program);
        self.owners.push(OnceLock::new());
        memory.keep();
        modules.keep();
        Ok(ModuleKey(key))
    }

    fn owner(&self, key: ModuleKey) -> Option<&OnceLock<Graph>> {
        self.owners.get(usize::try_from(key.0).ok()?)
    }

    /// The interpreter shares static cycles inside one graph and memoizes
    /// a dynamic root for one referrer. Across graphs a second evaluation
    /// could duplicate effects. Claim only when the loader is actually called.
    fn claim(&self, key: ModuleKey, graph: Graph) -> ModuleResolution {
        let Some(owner) = self.owner(key) else {
            return ModuleResolution::Denied;
        };
        // TODO(anp) Allow shared keys when the interpreter can reuse static
        // dependencies and dynamic targets across separately linked graphs.
        if *owner.get_or_init(|| graph) != graph {
            return ModuleResolution::Denied;
        }
        ModuleResolution::Module(key)
    }
}

impl ModuleLoader for Registry<'_> {
    type Error = TryReserveError;
    type ModuleBuffer = Vec<ModuleSlot>;

    async fn module_buffer(&self, count: usize) -> Result<Self::ModuleBuffer, Self::Error> {
        jillclimb_host::storage(count)
    }

    async fn resolve(
        &self,
        referrer: ModuleKey,
        request: ModuleRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        if request.attributes() != 0 {
            return Ok(ModuleResolution::Denied);
        }
        let Some(name) = request.specifier() else {
            return Ok(ModuleResolution::Denied);
        };
        let Some(&graph) = self.owner(referrer).and_then(OnceLock::get) else {
            return Ok(ModuleResolution::Denied);
        };
        let resolution = self.target(name).grant();
        let ModuleResolution::Module(key) = resolution else {
            return Ok(resolution);
        };
        Ok(self.claim(key, graph))
    }

    async fn resolve_dynamic(
        &self,
        request: DynamicRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        let (Scope::Test262, Some(referrer)) = (self.scope, request.referrer_id()) else {
            return Ok(ModuleResolution::Denied);
        };
        let resolution = self.target(request.specifier().iter().copied()).grant();
        let ModuleResolution::Module(key) = resolution else {
            return Ok(resolution);
        };
        Ok(self.claim(
            key,
            Graph::Import {
                root: key,
                referrer,
            },
        ))
    }
}

#[derive(Clone, Copy)]
enum Scope {
    Static,
    Test262,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Graph {
    Entry,
    Import {
        root: ModuleKey,
        referrer: ReferrerId,
    },
}

enum Target {
    Ready(ModuleResolution),
    File(usize),
}

impl Target {
    const fn grant(self) -> ModuleResolution {
        match self {
            Self::Ready(result) => result,
            Self::File(_) => ModuleResolution::Denied,
        }
    }
}

struct File<'a> {
    name: &'a str,
    bytes: &'a [u8],
    resolution: Option<ModuleResolution>,
}

fn matches(units: impl Iterator<Item = u16>, name: &str) -> bool {
    units.eq("./".encode_utf16().chain(name.encode_utf16()))
}

fn basename(name: &str) -> io::Result<()> {
    if matches!(name, "" | "." | "..") || name.contains(['/', '\\', '\0']) {
        return Err(io::Error::other("invalid module basename"));
    }
    Ok(())
}
