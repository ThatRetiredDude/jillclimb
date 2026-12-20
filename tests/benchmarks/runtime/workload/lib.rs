//! Offline fixtures and checked operations shared by the fixed and in-process runners.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::error::Error;
use std::ops::ControlFlow;

use jillclimb::{
    Budget, CacheError, CacheReader, CompileError, CompileOptions, ExecutionError, ExtensionHost,
    ExtensionId, Goal, Host, HostBinding, HostDispatch, HostResult, NativeResult, Node,
    ObjectPreview, OwnValue, Policy, Program, Realm, Resource, RootKey, Tree, Value, ValueHandle,
    compile, import_cache, parse,
};
use jillclimb_immediate_executor::run;
use jillclimb_local_storage::implement_storage;
use jillclimb_script_grant::ScriptGrant;
use jillclimb_sha256::Sha256;

const READ: ExtensionId = ExtensionId::new(1);

pub type Code = Program<Vec<u8>>;

/// The host and trusted setup program contain no mutable guest state.
pub struct Embedding<'a> {
    host: Fixtures<'a>,
    policy: Policy,
    setup: Code,
}

impl<'a> Embedding<'a> {
    pub fn json() -> Result<Self, CompileError<TryReserveError>> {
        Self::new(Fixtures(Vec::new()), "JSON.stringify")
    }

    fn new(host: Fixtures<'a>, source: &str) -> Result<Self, CompileError<TryReserveError>> {
        let policy = Policy::permissive();
        let setup = run(compile(&host, source, CompileOptions::default(), &policy))?;
        Ok(Self {
            host,
            policy,
            setup,
        })
    }

    /// Root the observer so each private realm can move into the sampler.
    pub fn prepare(&self) -> Result<Prepared<'_, 'a>, Box<dyn Error>> {
        let realm = Realm::new(&self.host, &self.policy);
        if !self.host.0.is_empty() {
            run(realm.install(
                None,
                "readFixture",
                HostBinding::Function {
                    arity: 1,
                    service: READ,
                },
            ))?;
        }
        let observer = run(realm.execute_owned_object(&self.setup))?
            .ok_or("missing observer")?
            .persist()?;
        let before = realm.used(Resource::Fuel)?;
        Ok(Prepared {
            realm,
            observer,
            before,
        })
    }
}

pub struct Module<'a> {
    pub embedding: Embedding<'a>,
    source: &'a str,
    expected: &'a str,
    trace: &'a str,
}

impl<'a> Module<'a> {
    pub fn new(data: &'a str) -> Result<Self, Box<dyn Error>> {
        let mut fields = data.split('\0');
        let source = fields.next().ok_or("missing source")?;
        let expected = fields.next().ok_or("missing output digest")?;
        let trace = fields.next().ok_or("missing expected trace")?;
        let embedding = Embedding::new(Fixtures(fields.collect()), include_str!("mock.js"))?;
        Ok(Self {
            embedding,
            source,
            expected,
            trace,
        })
    }

    fn options() -> CompileOptions {
        CompileOptions {
            goal: Goal::Module,
            ..CompileOptions::default()
        }
    }

    /// Parse source and check early errors without lowering or verifying bytecode.
    pub fn parse(&self) -> Result<Tree<Vec<Node>>, CompileError<TryReserveError>> {
        run(parse(
            &self.embedding.host,
            self.source,
            Self::options(),
            &self.embedding.policy,
        ))
    }

    /// Read and verify cache records for this source without compiling it.
    pub fn import<R>(&self, reader: &mut R) -> Result<Code, CacheError<TryReserveError, R::Error>>
    where
        R: CacheReader,
    {
        run(import_cache(
            &self.embedding.host,
            self.source,
            Self::options(),
            &self.embedding.policy,
            reader,
        ))
    }

    /// Compare the entire verified image outside the measured phase.
    pub fn check_code(&self, code: &Code, expected: &Code) -> Result<(), Box<dyn Error>> {
        let actual = code.borrowed().ok_or("missing bytecode")?;
        let reference = expected.borrowed().ok_or("missing reference bytecode")?;
        let mut budget = Budget::new(&self.embedding.policy);
        if actual.options() != reference.options()
            || !actual.identical(&self.embedding.host, &mut budget, &reference)?
        {
            return Err("wrong verified bytecode".into());
        }
        Ok(())
    }
}

pub struct Prepared<'h, 'a> {
    realm: Realm<'h, Fixtures<'a>>,
    observer: RootKey,
    before: usize,
}

impl Prepared<'_, '_> {
    /// Fuel since setup and outstanding realm reservations before any checks.
    pub fn usage(&self) -> Result<(usize, usize), ExecutionError<TryReserveError>> {
        let fuel = self.realm.used(Resource::Fuel)? - self.before;
        Ok((fuel, self.realm.used(Resource::MemoryBytes)?))
    }

    pub fn check_json(&self, bytes: &[u8], value: ValueHandle) -> Result<(), Box<dyn Error>> {
        let realm = &self.realm;
        let stringify = realm.claim_object(self.observer)?;
        let expected = std::str::from_utf8(bytes)?;
        if let Some(map) = expected.strip_prefix("{\"blocks\":{") {
            check_map(realm, value, map.strip_suffix("}}").ok_or("invalid map")?)?;
        } else {
            let result = run(realm.call_object(&stringify, ValueHandle::Undefined, &[value]))?;
            let ValueHandle::String(id) = result else {
                return Err("missing json result".into());
            };
            if !realm.with_string(id, |units| {
                units.iter().copied().eq(expected.encode_utf16())
            })? {
                return Err("json round trip failed".into());
            }
        }

        Ok(())
    }

    pub fn check_module(&self, module: &Module<'_>, value: RootKey) -> Result<(), Box<dyn Error>> {
        let realm = &self.realm;
        let observe = realm.claim_object(self.observer)?;
        let result = realm.claim(value)?;
        let completion = match realm.value_handle(&result)? {
            ValueHandle::Object(id) => realm.promise_result(id)?.ok_or("pending module")?,
            value => value,
        };
        if completion != ValueHandle::Undefined || realm.has_unhandled_rejection()? {
            return Err("invalid module completion or unhandled rejection".into());
        }
        let ValueHandle::String(id) =
            run(realm.call_object(&observe, ValueHandle::Undefined, &[]))?
        else {
            return Err("missing observation".into());
        };
        let observation = realm.with_string(id, String::from_utf16)??;
        let (events, output) = observation.split_once('\n').ok_or("missing trace")?;
        if events != module.trace {
            return Err("wrong call arguments, settlements or overlap".into());
        }
        let mut hash = Sha256::new();
        hash.update(output.as_bytes());
        if hash.finish() != module.expected {
            return Err("wrong emissions or writes".into());
        }

        Ok(())
    }
}

struct Fixtures<'a>(Vec<&'a str>);

impl Host for Fixtures<'_> {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl jillclimb::StringCompilationHost for Fixtures<'_> {
    type Compilation = ScriptGrant;

    fn string_compilation(&self) -> &ScriptGrant {
        ScriptGrant::select(true)
    }
}

implement_storage!(Fixtures<'_>; scripts);

impl ExtensionHost for Fixtures<'_> {
    fn native_service(&self, service: ExtensionId) -> bool {
        service == READ
    }

    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> Result<Option<HostResult<'_, Self>>, Self::Error> {
        let (host, service, call) = request.into_parts();
        let [Value::Number(index)] = call.arguments() else {
            return Ok(None);
        };
        let slot = *index as usize;
        if service != READ || slot as f64 != *index {
            return Ok(None);
        }
        let Some(text) = host.0.get(slot) else {
            return Ok(None);
        };
        let mut native = call.native().unwrap();
        let id = native.intern_str(text).await.unwrap();
        Ok(Some(native.finish(NativeResult::Return(Value::String(id)))))
    }
}

// Stringifying a wide object can dwarf the parse. Check the entire ordered
// map in linear time. These keys and base64 values need no JSON escaping.
fn check_map(
    realm: &Realm<'_, Fixtures<'_>>,
    value: ValueHandle,
    expected: &str,
) -> Result<(), Box<dyn Error>> {
    let ordinary = (ObjectPreview::Ordinary, false);
    let mut blocks = None;
    let root = value.object().ok_or("missing map wrapper")?;
    if realm.preview_object(root, usize::MAX, |name, value| {
        let OwnValue::Data(ValueHandle::Object(id)) = value else {
            return ControlFlow::Break(());
        };
        if blocks.is_some() || !name.iter().copied().eq("blocks".encode_utf16()) {
            return ControlFlow::Break(());
        }
        blocks = Some(id);
        ControlFlow::Continue(())
    })? != ordinary
    {
        return Err("invalid map wrapper".into());
    }
    let mut entries = expected.rsplit(',');
    let mut values = Vec::new();
    let object = blocks.ok_or("missing blocks")?;
    // Properties arrive newest first. The realm is busy until the visit
    // returns, so defer with_string until the scan completes.
    let scan = realm.preview_object(object, usize::MAX, |name, value| {
        let OwnValue::Data(ValueHandle::String(id)) = value else {
            return ControlFlow::Break(());
        };
        let Some((key, text)) = entries.next().and_then(|entry| {
            entry
                .strip_prefix('"')?
                .strip_suffix('"')?
                .split_once("\":\"")
        }) else {
            return ControlFlow::Break(());
        };
        if !name.iter().copied().eq(key.encode_utf16()) {
            return ControlFlow::Break(());
        }
        values.push((id, text));
        ControlFlow::Continue(())
    })?;
    if scan != ordinary || entries.next().is_some() {
        return Err("invalid map entries".into());
    }
    for (id, text) in values {
        if !realm.with_string(id, |units| units.iter().copied().eq(text.encode_utf16()))? {
            return Err("wrong map value".into());
        }
    }
    Ok(())
}

// Only these synchronous boundaries toggle collection. Mock dispatch,
// argument serialization, reply loading and promise turns count as guest
// execution. Fixture preparation, comparison and teardown never do.
#[inline(never)]
pub fn profile_json(
    state: &Prepared<'_, '_>,
    bytes: &[u8],
) -> Result<ValueHandle, ExecutionError<TryReserveError>> {
    run(state.realm.parse_json(bytes))
}

#[inline(never)]
pub fn profile_compile(module: &Module<'_>) -> Result<Code, CompileError<TryReserveError>> {
    run(compile(
        &module.embedding.host,
        module.source,
        Module::options(),
        &module.embedding.policy,
    ))
}

#[inline(never)]
pub fn profile_execute(
    state: &Prepared<'_, '_>,
    program: &Code,
) -> Result<RootKey, ExecutionError<TryReserveError>> {
    let realm = &state.realm;
    // Keep the completion rooted across jobs and the move to untimed validation.
    let value = realm.persist(realm.retain(run(realm.execute_value(program))?)?)?;
    while run(realm.run_next_job())? {}
    Ok(value)
}
