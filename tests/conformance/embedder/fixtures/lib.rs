//! In-memory, same-directory module registry for one test execution.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::io;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    Budget, CompileError, CompileOptions, ErrorKind, Fault, Goal, ModuleError, ModuleKey,
    ModuleLoader, ModuleRequest, ModuleResolution, ModuleSlot, Policy, Program, Realm, Resource,
    Runtime, Value, compile, module_specifier,
};

const ROOT: ModuleKey = ModuleKey(0);

/// Only explicitly supplied names can resolve. The root itself is a
/// valid dependency and always retains its original identity.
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

    /// Inspect verified static requests and compile reachable source
    /// modules exactly once. The interpreter determines link order and
    /// whether to report a particular dependency's syntax error.
    pub fn execute<H>(
        mut self,
        realm: &Realm<'_, H>,
        root: Program<Vec<u8>>,
        policy: &Policy,
    ) -> Result<Value, ModuleError<TryReserveError>>
    where
        H: Runtime<Error = TryReserveError>,
    {
        let mut programs = Vec::new();
        let mut budget = Budget::new(policy);
        retain(&mut programs, &mut budget, root)?;
        let mut index = 0;
        while index < programs.len() {
            for row in 0..programs[index].sections().module_entries {
                let Some(file) = module_specifier(&programs[index], row).and_then(|name| {
                    self.files
                        .iter_mut()
                        .find(|file| file.matches(name.clone()))
                }) else {
                    continue;
                };
                if file.resolution.is_some() || file.name.ends_with(".json") {
                    continue;
                }
                let Ok(source) = str::from_utf8(file.bytes) else {
                    continue;
                };
                let options = CompileOptions {
                    goal: Goal::Module,
                    ..CompileOptions::default()
                };
                file.resolution = Some(match run(compile(&Local, source, options, policy)) {
                    Ok(program) => {
                        ModuleResolution::Module(retain(&mut programs, &mut budget, program)?)
                    }
                    Err(CompileError::Syntax { .. }) => {
                        ModuleResolution::Rejected(ErrorKind::Syntax)
                    }
                    Err(CompileError::Fault(Fault::Unsupported)) => ModuleResolution::Denied,
                    Err(CompileError::Fault(error)) => return Err(error.into()),
                });
            }
            index += 1;
        }
        run(realm.execute_module(ROOT, &programs, &self))
    }
}

impl ModuleLoader for Fixtures<'_> {
    type Error = TryReserveError;
    type ModuleBuffer = Vec<ModuleSlot>;

    async fn module_buffer(&self, count: usize) -> Result<Self::ModuleBuffer, Self::Error> {
        jillclimb_host::storage(count)
    }

    async fn resolve(
        &self,
        _referrer: ModuleKey,
        request: ModuleRequest<'_>,
    ) -> Result<ModuleResolution, Self::Error> {
        // TODO(anp) Support typed imports when the runtime accepts
        // synthetic module records. Never treat JSON as executable source.
        if request.attributes() != 0 {
            return Ok(ModuleResolution::Denied);
        }
        let Some(name) = request.specifier() else {
            return Ok(ModuleResolution::Denied);
        };
        if name
            .clone()
            .eq("./".encode_utf16().chain(self.root.encode_utf16()))
        {
            return Ok(ModuleResolution::Module(ROOT));
        }
        for file in &self.files {
            if file.matches(name.clone()) {
                return Ok(file.resolution.unwrap_or(ModuleResolution::Denied));
            }
        }
        Ok(ModuleResolution::Denied)
    }
}

struct File<'a> {
    name: &'a str,
    bytes: &'a [u8],
    resolution: Option<ModuleResolution>,
}

impl File<'_> {
    fn matches(&self, units: impl Iterator<Item = u16>) -> bool {
        units.eq("./".encode_utf16().chain(self.name.encode_utf16()))
    }
}

fn basename(name: &str) -> io::Result<()> {
    if matches!(name, "" | "." | "..") || name.contains(['/', '\\', '\0']) {
        return Err(io::Error::other("invalid module basename"));
    }
    Ok(())
}

fn retain(
    programs: &mut Vec<Program<Vec<u8>>>,
    budget: &mut Budget,
    program: Program<Vec<u8>>,
) -> Result<ModuleKey, Fault<TryReserveError>> {
    budget.charge(&Local, Resource::Modules, 1)?;
    budget.charge(&Local, Resource::MemoryBytes, program.byte_len())?;
    let key = u32::try_from(programs.len()).map_err(|_| Fault::Overflow)?;
    programs.try_reserve(1).map_err(Fault::Host)?;
    programs.push(program);
    Ok(ModuleKey(key))
}
