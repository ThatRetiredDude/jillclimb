//! In-memory, same-directory module registry for one test execution.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::io;
use std::pin::pin;
use std::sync::OnceLock;

use jillclimb_host::{Deadline, JsonScratch, run};
use jillclimb_interpreter::bytecode::{Constant, ModuleEntry, ModuleEntryId};
use jillclimb_interpreter::{
    Budget, CompileError, CompileOptions, DynamicRequest, ErrorKind, ExecutionError, Fault, Goal,
    JsonModule, JsonModuleError, ModuleError, ModuleKey, ModuleLoader, ModuleRequest,
    ModuleResolution, ModuleSlot, Policy, Program, Realm, ReferrerId, Resource, Runtime,
    TextModule, Value, compile, module_specifier,
};

/// Only explicitly supplied names can resolve. The root itself is a
/// valid dependency when compiled with the module goal.
pub struct Fixtures<'a> {
    root: &'a str,
    files: Vec<File<'a>>,
    directory: Option<Directory<'a>>,
    deadline: Deadline,
}

impl<'a> Fixtures<'a> {
    pub fn new(root: &'a str) -> io::Result<Self> {
        basename(root)?;
        Ok(Self {
            root,
            files: Vec::new(),
            directory: None,
            deadline: Deadline::default(),
        })
    }

    /// Use the parent request's deadline for the whole dependency graph.
    pub fn with_deadline(mut self, deadline: Deadline) -> Self {
        self.deadline = deadline;
        self
    }

    pub fn add(&mut self, name: &'a str, bytes: &'a [u8]) -> io::Result<()> {
        if self.directory.is_some() {
            return Err(io::Error::other("fixture directory already closed"));
        }
        basename(name)?;
        if name == self.root || self.files.iter().any(|file| file.name == name) {
            return Err(io::Error::other("ambiguous module identity"));
        }
        self.files.try_reserve(1).map_err(io::Error::other)?;
        self.files.push(File {
            name,
            bytes,
            resolution: None,
            text: None,
            json: None,
        });
        Ok(())
    }

    /// The test host attests that these are all sibling names. Require
    /// the root and every granted file before enabling absence checks.
    pub fn close_directory(&mut self, bytes: &'a [u8]) -> io::Result<()> {
        if self.directory.is_some() || self.files.is_empty() {
            return Err(io::Error::other("unexpected fixture directory"));
        }
        let directory = Directory::parse(bytes)?;
        if directory.names.binary_search(&self.root).is_err()
            || self
                .files
                .iter()
                .any(|file| directory.names.binary_search(&file.name).is_err())
        {
            return Err(io::Error::other("incomplete fixture directory"));
        }
        self.directory = Some(directory);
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
            let pending = self.realm.pending_module(|request| {
                registry.target(request.specifier().iter().copied(), Format::Source)
            })?;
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
    root_text: Option<ModuleResolution>,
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
            root_text: None,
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

    /// Keys distinguish names and types, even for byte-identical files.
    /// Looking up a name never compiles code or touches the filesystem.
    fn target(&self, name: impl Iterator<Item = u16> + Clone, format: Format) -> Target {
        if matches!(self.scope, Scope::Static) && !matches!(format, Format::Source) {
            return Target::Ready(ModuleResolution::Denied);
        }
        if let Some(key) = self.root_key
            && matches(name.clone(), self.fixtures.root)
        {
            return match format {
                Format::Source => Target::Ready(ModuleResolution::Module(key)),
                Format::Text => self
                    .root_text
                    .map_or(Target::Text(Origin::Entry(key)), Target::Ready),
                Format::Json => Target::Ready(ModuleResolution::Denied),
            };
        }
        for (index, file) in self.fixtures.files.iter().enumerate() {
            if matches(name.clone(), file.name) {
                return match format {
                    Format::Source => file.resolution.map_or(Target::File(index), Target::Ready),
                    Format::Text => file
                        .text
                        .map_or(Target::Text(Origin::File(index)), Target::Ready),
                    Format::Json if file.name.ends_with(".json") => {
                        file.json.map_or(Target::Json(index), Target::Ready)
                    }
                    Format::Json => Target::Ready(ModuleResolution::Denied),
                };
            }
        }
        Target::Unlisted
    }

    /// Scan only the newly appended suffix. A cycle back to a prepared
    /// file or the module root retains its key without appending work.
    fn discover(&mut self, mut index: usize) -> Result<(), Fault<TryReserveError>> {
        while index < self.programs.len() {
            for row in 0..self.programs[index].sections().module_entries {
                self.budget.check(&self.fixtures.deadline)?;
                let program = &self.programs[index];
                let Some(name) = module_specifier(program, row) else {
                    continue;
                };
                let Some(format) = Format::declared(program, row) else {
                    continue;
                };
                match self.target(name, format) {
                    Target::File(index) => self.prepare(index)?,
                    Target::Text(origin) => self.prepare_text(origin)?,
                    Target::Json(index) => self.prepare_json(index)?,
                    Target::Ready(_) | Target::Unlisted => {}
                }
            }
            index += 1;
        }
        Ok(())
    }

    fn prepare(&mut self, index: usize) -> Result<(), Fault<TryReserveError>> {
        let file = &self.fixtures.files[index];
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
            match run(compile(
                &self.fixtures.deadline,
                source,
                options,
                self.budget.policy(),
            )) {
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

    fn prepare_text(&mut self, origin: Origin) -> Result<(), Fault<TryReserveError>> {
        let text = match origin {
            Origin::Entry(key) => {
                let index = usize::try_from(key.0).map_err(|_| Fault::Overflow)?;
                Some(self.programs[index].source().ok_or(Fault::InvalidState)?)
            }
            Origin::File(index) => str::from_utf8(self.fixtures.files[index].bytes).ok(),
        };
        let result = if let Some(text) = text {
            let program = run(pin!(
                TextModule::new(text).compile(&self.fixtures.deadline, self.budget.policy())
            ))?;
            ModuleResolution::Module(self.retain(program)?)
        } else {
            ModuleResolution::Denied
        };
        match origin {
            Origin::Entry(_) => self.root_text = Some(result),
            Origin::File(index) => self.fixtures.files[index].text = Some(result),
        }
        Ok(())
    }

    /// Preserve the loader's error phase. Only invalid JSON is a guest
    /// syntax error. Refusals and resource limits remain terminal faults.
    fn prepare_json(&mut self, index: usize) -> Result<(), Fault<TryReserveError>> {
        let resolution = if let Ok(source) = str::from_utf8(self.fixtures.files[index].bytes) {
            let parsed = run(pin!(JsonModule::new(source).compile(
                &self.fixtures.deadline,
                &JsonScratch,
                self.budget.policy()
            )));
            match parsed {
                Ok(program) => ModuleResolution::Module(self.retain(program)?),
                Err(JsonModuleError::Syntax { .. }) => {
                    ModuleResolution::Rejected(ErrorKind::Syntax)
                }
                Err(JsonModuleError::Fault(fault)) => return Err(fault),
            }
        } else {
            ModuleResolution::Denied
        };
        self.fixtures.files[index].json = Some(resolution);
        Ok(())
    }

    fn retain(&mut self, program: Program<Vec<u8>>) -> Result<ModuleKey, Fault<TryReserveError>> {
        let bytes = program
            .byte_len()
            .checked_add(size_of_val(&program))
            .and_then(|n| n.checked_add(size_of::<OnceLock<Graph>>()))
            .ok_or(Fault::Overflow)?;
        let mut modules = self
            .budget
            .reserve(&self.fixtures.deadline, Resource::Modules, 1)?;
        let memory = modules.reserve(&self.fixtures.deadline, Resource::MemoryBytes, bytes)?;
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

    // Reserve data-module requests for the resolver. Their missing grant
    // must remain distinct from a SyntaxError for an unknown key.
    const STATIC_IMPORT_ATTRIBUTES: &'static [&'static str] = &["type"];

    async fn module_buffer(&self, count: usize) -> Result<Self::ModuleBuffer, Self::Error> {
        jillclimb_host::storage(count)
    }

    async fn resolve(
        &self,
        referrer: ModuleKey,
        request: ModuleRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        let Some(format) = Format::requested(&request) else {
            return Ok(ModuleResolution::Denied);
        };
        let Some(name) = request.specifier() else {
            return Ok(ModuleResolution::Denied);
        };
        let Some(&graph) = self.owner(referrer).and_then(OnceLock::get) else {
            return Ok(ModuleResolution::Denied);
        };
        let resolution = self.target(name, format).grant();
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
        let name = request.specifier();
        let target = self.target(name.iter().copied(), Format::Source);
        if let Target::Unlisted = target
            && let Some(directory) = &self.fixtures.directory
            && directory.absent_script(name)
        {
            return Ok(ModuleResolution::Rejected(ErrorKind::Type));
        }
        let resolution = target.grant();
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
    Text(Origin),
    Json(usize),
    Unlisted,
}

impl Target {
    const fn grant(self) -> ModuleResolution {
        match self {
            Self::Ready(result) => result,
            Self::File(_) | Self::Text(_) | Self::Json(_) | Self::Unlisted => {
                ModuleResolution::Denied
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Origin {
    Entry(ModuleKey),
    File(usize),
}

#[derive(Clone, Copy)]
enum Format {
    Source,
    Text,
    Json,
}

impl Format {
    /// Inspect the verified rows so discovery never compiles data as JS.
    /// Resolution repeats the check on the live request before granting it.
    fn declared(program: &Program<Vec<u8>>, row: u32) -> Option<Self> {
        let next = row.checked_add(1)?;
        if next == program.sections().module_entries {
            return Some(Self::Source);
        }
        let ModuleEntry::Attribute { key, value } = program.module_entry(ModuleEntryId(next))?
        else {
            return Some(Self::Source);
        };
        if matches!(
            program.module_entry(ModuleEntryId(next.checked_add(1)?)),
            Some(ModuleEntry::Attribute { .. })
        ) {
            return None;
        }
        let (Constant::String(key), Constant::String(value)) =
            (program.constant(key)?, program.constant(value)?)
        else {
            return None;
        };
        Self::typed(program.text(key)?, program.text(value)?)
    }

    fn requested(request: &ModuleRequest<'_>) -> Option<Self> {
        match request.attributes() {
            0 => Some(Self::Source),
            1 => {
                let (key, value) = request.attribute(0)?;
                Self::typed(key, value)
            }
            _ => None,
        }
    }

    fn typed(
        key: impl Iterator<Item = u16>,
        value: impl Iterator<Item = u16> + Clone,
    ) -> Option<Self> {
        if !key.eq("type".encode_utf16()) {
            return None;
        }
        if value.clone().eq("json".encode_utf16()) {
            return Some(Self::Json);
        }
        // TODO(anp) Accept bytes once a typed entry point exists.
        value.eq("text".encode_utf16()).then_some(Self::Text)
    }
}

struct File<'a> {
    name: &'a str,
    bytes: &'a [u8],
    resolution: Option<ModuleResolution>,
    text: Option<ModuleResolution>,
    json: Option<ModuleResolution>,
}

struct Directory<'a> {
    names: Vec<&'a str>,
}

impl<'a> Directory<'a> {
    fn parse(bytes: &'a [u8]) -> io::Result<Self> {
        let mut names = Vec::new();
        for name in str::from_utf8(bytes).map_err(io::Error::other)?.split('\0') {
            basename(name)?;
            if names.last().is_some_and(|&last| last >= name) {
                return Err(io::Error::other("unordered fixture directory"));
            }
            names.try_reserve(1).map_err(io::Error::other)?;
            names.push(name);
        }
        Ok(Self { names })
    }

    /// Absence is meaningful only for a simple local JS file. In particular
    /// paths, URLs, other module types and unpaired surrogates stay denied.
    fn absent_script(&self, specifier: &[u16]) -> bool {
        let Some(name) = specifier.strip_prefix(&b"./".map(u16::from)) else {
            return false;
        };
        let Some(stem) = name.strip_suffix(&b".js".map(u16::from)) else {
            return false;
        };
        if stem.is_empty() {
            return false;
        }
        for &unit in stem {
            let Ok(byte) = u8::try_from(unit) else {
                return false;
            };
            if !byte.is_ascii_alphanumeric() && !matches!(byte, b'_' | b'-') {
                return false;
            }
        }
        // An ASCII query has the same ordering against UTF-8 and UTF-16.
        self.names
            .binary_search_by(|s| s.bytes().map(u16::from).cmp(name.iter().copied()))
            .is_err()
    }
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
