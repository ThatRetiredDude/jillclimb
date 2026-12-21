//! A metered script realm with rewindable checkpoints stored in the browser.
#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::fmt::Display;
use std::io;
use std::ops::ControlFlow;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use jillclimb::{
    AdapterSource, Atom, BigInt, BigIntHandle, Budget, Checkpoint, CompileOptions, ExecutionError,
    ExtensionHost, ExtensionId, GlobalBinding, Host, HostBinding, HostDispatch, HostResult, Limit,
    ObjectHandle, ObjectId, ObjectPreview, OrdinaryProperty, OwnValue, Policy, Realm, Resource,
    SnapshotWriter, StringHandle, ValueHandle, compile,
};
use jillclimb_local_storage::implement_storage;
use jillclimb_snapshot_codec::{Encoding, Input, Output};
use serde_json::{Value as Json, json};

// Each turn runs synchronously on one worker. Never capture this output in the
// checkpoint: rewinding should restore guest state, not repeat console effects.
thread_local! {
    static CONSOLE: RefCell<String> = const { RefCell::new(String::new()) };
}

pub const MAX_SOURCE: usize = 64 * 1024;
pub const MAX_SNAPSHOT: usize = 16 * 1024 * 1024;
const MAX_OUTPUT: usize = 16 * 1024;
const MAX_BINDINGS: usize = 48;
const MAX_INSPECTED_SOURCE: usize = 256 * 1024;
const MAX_FIELDS: usize = 12;
const MAX_PREVIEW: usize = 120;
const MAX_BINDING_KEY: usize = 512;
const MAX_VIEW: usize = 64 * 1024;
const VIEW_BINDING: &str = "__jillclimbView";
const FAILURE_BINDING: &str = "__jillclimbFailure";
const LOG: ExtensionId = ExtensionId::new(1);
const LEGACY_MAGIC: &[u8; 8] = b"JILLWEB1";
const MAGIC: &[u8; 8] = b"JILLWEB2";
const HEADER: usize =
    MAGIC.len() + size_of::<u64>() + size_of::<usize>() * (1 + Resource::ALL.len());
// The charts measure the entire branch. Stop terminates its worker rather
// than making later clicks fail because earlier turns used the budget.
const POLICY: Policy = {
    let mut policy = Policy::bounded();
    policy.set(Resource::Fuel, Limit::Unlimited);
    policy.set(Resource::MemoryBytes, Limit::Unlimited);
    policy
};

pub struct Repl {
    realm: Realm<'static, Browser>,
    log: jillclimb::RootKey,
}

enum Writer {
    Standard,
    Owned35,
    Owned37,
}

impl Repl {
    pub fn new() -> Result<Self, String> {
        let realm = Realm::new(&Browser, &POLICY);
        let console = drive(realm.install(None, "console", HostBinding::Object))?;
        let binding = HostBinding::Function {
            arity: 1,
            service: LOG,
        };
        let log = drive(realm.install(Some(console), "log", binding))?;
        let root = realm.retain(ValueHandle::Object(log)).map_err(message)?;
        let log = realm.persist(root).map_err(message)?;
        let repl = Self { realm, log };
        repl.install_window(false)?;
        Ok(repl)
    }

    /// Restore only trusted checkpoints. Any script on this origin can
    /// replace the spent counters and console method ID in `IndexedDB`.
    pub fn restore(bytes: &[u8]) -> Result<Self, String> {
        Self::restore_from(bytes, Writer::Standard)
    }

    /// An owned-storage v35 checkpoint without a retained program has no
    /// bytecode version to identify its writer. Authenticate it before import.
    pub fn restore_owned_v35(bytes: &[u8]) -> Result<Self, String> {
        Self::restore_from(bytes, Writer::Owned35)
    }

    /// Import a trusted checkpoint from the owned-storage v37 writer.
    /// Both v37 writers used JILLWEB2 but charged different storage costs.
    /// The host must establish which writer produced the receipt.
    pub fn restore_owned_v37(bytes: &[u8]) -> Result<Self, String> {
        Self::restore_from(bytes, Writer::Owned37)
    }

    fn restore_from(mut bytes: &[u8], writer: Writer) -> Result<Self, String> {
        if bytes.len() > MAX_SNAPSHOT {
            return Err("invalid or incompatible browser checkpoint".into());
        }
        let log = match &take(&mut bytes)? {
            MAGIC => LogBinding::Handle(jillclimb::HandleId::new(u64::from_le_bytes(take(
                &mut bytes,
            )?))),
            LEGACY_MAGIC => LogBinding::Slot(ObjectId::new(u32::from_le_bytes(take(&mut bytes)?))),
            _ => return Err("invalid or incompatible browser checkpoint".into()),
        };
        let extent = usize::from_le_bytes(take(&mut bytes)?);
        let mut budget = Budget::new(&POLICY);
        for &resource in Resource::ALL {
            let used = usize::from_le_bytes(take(&mut bytes)?);
            budget.spend(&Browser, resource, used).map_err(message)?;
        }
        // The two v36 writers use different browser envelopes. The
        // trusted header selects the layout, never the spent counts.
        let checkpoint = match (writer, &log) {
            (Writer::Owned35, LogBinding::Slot(_)) => {
                jillclimb::StoredCheckpoint::from_owned_v35(&Browser, &budget, extent)
            }
            (Writer::Owned35, LogBinding::Handle(_)) | (Writer::Owned37, LogBinding::Slot(_)) => {
                return Err("invalid or incompatible browser checkpoint".into());
            }
            (Writer::Owned37, LogBinding::Handle(_)) => {
                jillclimb::StoredCheckpoint::from_owned_v37(&Browser, &budget, extent)
            }
            (Writer::Standard, LogBinding::Slot(_))
                if jillclimb::SnapshotReader::read(&mut Input::new(Encoding::Varint, bytes))
                    .map_err(message)?
                    == Some(Atom::U32(36)) =>
            {
                jillclimb::StoredCheckpoint::from_owned_v36(&Browser, &budget, extent)
            }
            (Writer::Standard, _) => Checkpoint::from_trusted_parts(&Browser, &budget, extent),
        }
        .map_err(message)?;
        let mut input = Input::new(Encoding::Varint, bytes);
        let realm = drive(Realm::restore(&Browser, &POLICY, &checkpoint, &mut input))?;
        // The guest may have deleted console.log but retained its function
        // in a promise reaction. Rebind that identity, never a property lookup.
        let method = match log {
            LogBinding::Handle(id) => realm.restored_object(checkpoint.trusted_object(id)),
            LogBinding::Slot(id) => realm.legacy_object(checkpoint.trusted_legacy_object(id)),
        }
        .map_err(message)?;
        let log = realm.object_handle(&method).map_err(message)?;
        realm.bind_function(log, Some(LOG)).map_err(message)?;
        let log = method.persist().map_err(message)?;
        Ok(Self { realm, log })
    }

    pub fn save(&self) -> Result<Vec<u8>, String> {
        let mut stream = Bounded(Output::new(Encoding::Varint));
        let checkpoint = self.realm.snapshot(&mut stream).map_err(message)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(HEADER + stream.0.bytes().len())
            .map_err(message)?;
        bytes.extend_from_slice(MAGIC);
        let log = checkpoint
            .object(self.log)
            .ok_or("invalid browser checkpoint binding")?;
        bytes.extend_from_slice(&log.id().index().to_le_bytes());
        bytes.extend_from_slice(&checkpoint.bytes().to_le_bytes());
        for &resource in Resource::ALL {
            bytes.extend_from_slice(&checkpoint.budget().used(resource).to_le_bytes());
        }
        bytes.extend_from_slice(stream.0.bytes());
        Ok(bytes)
    }

    /// Record compilation errors and guest exceptions in the transcript.
    /// On `Err`, the caller discards this realm and keeps the last checkpoint.
    pub fn run(&self, source: &str) -> Result<Json, String> {
        if source.len() > MAX_SOURCE {
            return Err("script exceeds 64 KiB".into());
        }
        // Older checkpoints have no window. Install it on the first new
        // turn, never on seek, and leave an existing user binding alone.
        if self.window_binding(VIEW_BINDING)?.is_none() {
            self.install_window(true)?;
        }
        let options = CompileOptions::default();
        let mut log = String::new();
        let mut completion = None;
        let mut diagnostic = None;
        match drive(compile(&Browser, source, options, &POLICY)) {
            Err(error) => diagnostic = Some(bounded_text(error)),
            Ok(program) => {
                CONSOLE.with_borrow_mut(String::clear);
                drive(async {
                    let (value, thrown) = match self.realm.execute_owned(&program).await {
                        Ok(value) => (value, false),
                        Err(ExecutionError::Exception(value)) => (value, true),
                        Err(ExecutionError::Busy) => return Err(ExecutionError::Busy),
                        Err(ExecutionError::JobCallLimit) => {
                            return Err(ExecutionError::JobCallLimit);
                        }
                        Err(ExecutionError::Fault(fault)) => {
                            return Err(ExecutionError::Fault(fault));
                        }
                    };
                    while self.realm.run_next_job().await? {}
                    log = CONSOLE.take();
                    // A full console must never hide the script's outcome.
                    let raw = self.realm.value_handle(&value)?;
                    if thrown {
                        diagnostic = Some(format!("uncaught {}", self.result_text(raw)?));
                    } else if raw != ValueHandle::Undefined {
                        completion = Some(self.result_text(raw)?);
                    }
                    Ok::<_, ExecutionError<io::Error>>(())
                })?;
            }
        }
        if let Some(ValueHandle::String(id)) = self.window_binding(FAILURE_BINDING)? {
            return Err(self.realm.with_string(id, string).map_err(message)?);
        }
        // Rejections belong to the selected realm, including after rewind.
        let unhandled = self.realm.has_unhandled_rejection().map_err(message)?;
        Ok(
            json!({"log": log, "completion": completion, "diagnostic": diagnostic, "unhandled": unhandled}),
        )
    }

    fn result_text(&self, value: ValueHandle) -> Result<String, ExecutionError<io::Error>> {
        if let Some(object) = value.object()
            && let Some(label) = self.realm.error_label(value)?
        {
            let mut text = label.to_string();
            let property = self
                .realm
                .inspect_object(object, &b"message".map(u16::from))?;
            if let Some(OwnValue::Data(ValueHandle::String(message))) =
                property.map(OrdinaryProperty::value)
            {
                let detail = self.realm.with_string(message, string)?;
                if !detail.is_empty() {
                    text.push_str(": ");
                    append(&mut text, &detail);
                }
            }
            return Ok(text);
        }
        let text = self.display(value)?;
        if text.is_empty() {
            return Ok("\"\"".into());
        }
        Ok(bounded_text(text))
    }

    /// Cumulative execution fuel and currently reserved guest bytes.
    pub fn stats(&self) -> Result<(usize, usize), String> {
        let fuel = self.realm.used(Resource::Fuel).map_err(message)?;
        let memory = self.realm.used(Resource::MemoryBytes).map_err(message)?;
        Ok((fuel, memory))
    }

    /// The window isn't subject to the inspector's binding or text limits.
    /// Read only data slots: restoring a view must never call a component.
    pub fn view(&self) -> Result<String, String> {
        let Some(ValueHandle::String(id)) = self.window_binding(VIEW_BINDING)? else {
            return Ok("null".into());
        };
        self.realm
            .with_string(id, |units| {
                if units.len() > MAX_VIEW {
                    return "null".into();
                }
                String::from_utf16_lossy(units)
            })
            .map_err(message)
    }

    fn install_window(&self, legacy: bool) -> Result<(), String> {
        let program = drive(compile(
            &Browser,
            include_str!("window.bundle.js"),
            CompileOptions::default(),
            &POLICY,
        ))?;
        let source = AdapterSource::new(&program).ok_or("window adapter must be a script")?;
        drive(async {
            match self.realm.install_adapter(source).await {
                // A previous session may have shadowed React's dependencies
                // (e.g. Symbol). Keep the console usable in that realm.
                Err(ExecutionError::Exception(_)) if legacy => Ok(()),
                result => result,
            }
        })
    }

    fn window_binding(&self, key: &str) -> Result<Option<ValueHandle>, String> {
        let mut found = None;
        self.realm
            .inspect_bindings(|name, _, value| {
                if name == b"ui".map(u16::from) || name == b"React".map(u16::from) {
                    found = Some(ValueHandle::Undefined);
                    return ControlFlow::Break(());
                }
                if name.iter().copied().eq(key.encode_utf16()) {
                    found = Some(value.unwrap_or(ValueHandle::Undefined));
                    return ControlFlow::Break(());
                }
                ControlFlow::Continue(())
            })
            .map_err(message)?;
        Ok(found)
    }

    /// Preview global bindings and one level of properties without running
    /// guest code. Each visitor holds the realm lease, so defer all other
    /// reads until after it returns.
    pub fn variables(&self) -> Result<Json, String> {
        let mut bindings = Vec::new();
        let mut truncated = false;
        self.realm
            .inspect_bindings(|name, binding, value| {
                if binding == GlobalBinding::Mutable
                    && (name.iter().copied().eq(VIEW_BINDING.encode_utf16())
                        || name.iter().copied().eq(FAILURE_BINDING.encode_utf16()))
                {
                    return ControlFlow::Continue(());
                }
                if bindings.len() == MAX_BINDINGS {
                    truncated = true;
                    return ControlFlow::Break(());
                }
                // Only clipped labels need a separate identity. Never guess a
                // match across checkpoints if even the key exceeds our budget.
                let key = match name.len() {
                    ..=MAX_PREVIEW => None,
                    ..=MAX_BINDING_KEY => Some(json!(name)),
                    _ => Some(Json::Null),
                };
                bindings.push((preview_text(name), key, binding, value));
                ControlFlow::Continue(())
            })
            .map_err(message)?;
        let mut items = Vec::new();
        let mut scripts = InspectedScripts::default();
        for (name, key, binding, value) in bindings {
            let mut item = match value {
                Some(ValueHandle::Object(id)) => self.object(id, &mut scripts).map_err(message)?,
                Some(value) => self.leaf(value).map_err(message)?,
                None if binding == GlobalBinding::Property => json!({"kind": "accessor"}),
                None => json!({"kind": "uninitialized"}),
            };
            item["name"] = name;
            if let Some(key) = key {
                item["key"] = key;
            }
            item["binding"] = match binding {
                GlobalBinding::Mutable => "let",
                GlobalBinding::Immutable => "const",
                GlobalBinding::Property => "global",
            }
            .into();
            items.push(item);
        }
        Ok(json!({"version": 2, "items": items, "truncated": truncated, "scripts": scripts.text}))
    }

    fn object(
        &self,
        id: ObjectHandle,
        scripts: &mut InspectedScripts,
    ) -> Result<Json, ExecutionError<io::Error>> {
        let mut properties = Vec::new();
        let (kind, truncated) = self.realm.preview_object(id, 128, |key, value| {
            if properties.len() == MAX_FIELDS {
                return ControlFlow::Break(());
            }
            properties.push((preview_text(key), value));
            ControlFlow::Continue(())
        })?;
        let mut item = match kind {
            ObjectPreview::Promise => {
                let (state, result) = match self.realm.promise_result(id) {
                    Ok(None) => ("pending", None),
                    Ok(Some(value)) => ("fulfilled", Some(self.leaf(value)?)),
                    Err(ExecutionError::Exception(value)) => ("rejected", Some(self.leaf(value)?)),
                    Err(error) => return Err(error),
                };
                json!({"kind": "promise", "state": state, "result": result})
            }
            ObjectPreview::Function | ObjectPreview::AsyncFunction => {
                let name = self.realm.inspect_object(id, &b"name".map(u16::from))?;
                let name = match name.map(OrdinaryProperty::value) {
                    Some(OwnValue::Data(ValueHandle::String(name))) => {
                        self.realm.with_string(name, preview_text)?
                    }
                    _ => Json::from(""),
                };
                let prefix = if matches!(kind, ObjectPreview::AsyncFunction) {
                    "async "
                } else {
                    ""
                };
                let mut function = if let Some(name) = name.as_str() {
                    json!({"kind": "function", "value": format!("{prefix}{name}()")})
                } else {
                    json!({"kind": "function", "value": name, "prefix": prefix})
                };
                if let Some(Some(range)) = self
                    .realm
                    .inspect_function_source(id, |bytes, span| scripts.locate(bytes, span))?
                {
                    function["generated"] = range;
                }
                function
            }
            ObjectPreview::Resolve => json!({"kind": "function", "value": "resolve()"}),
            ObjectPreview::Reject => json!({"kind": "function", "value": "reject()"}),
            ObjectPreview::Array(length) => json!({"kind": "array", "length": length}),
            ObjectPreview::Ordinary => json!({"kind": "object"}),
            ObjectPreview::Opaque => json!({"kind": "opaque"}),
            ObjectPreview::Proxy => json!({"kind": "proxy"}),
        };
        if matches!(kind, ObjectPreview::Array(_) | ObjectPreview::Ordinary) {
            let mut fields = Vec::new();
            // The property chain runs newest first. Don't follow object
            // references here: the graph may be cyclic or arbitrarily deep.
            for (name, value) in properties.into_iter().rev() {
                let mut field = match value {
                    OwnValue::Data(value) => self.leaf(value)?,
                    OwnValue::Accessor => json!({"kind": "accessor"}),
                    OwnValue::Absent => continue,
                };
                field["name"] = name;
                fields.push(field);
            }
            item["fields"] = fields.into();
            item["truncated"] = truncated.into();
        }
        Ok(item)
    }

    fn leaf(&self, value: ValueHandle) -> Result<Json, ExecutionError<io::Error>> {
        let kind = match value {
            ValueHandle::String(id) => {
                let text = self.realm.with_string(id, preview_text)?;
                return Ok(json!({"kind": "string", "value": text}));
            }
            ValueHandle::Undefined => "undefined",
            ValueHandle::Null => "null",
            ValueHandle::Boolean(_) => "boolean",
            ValueHandle::Number(_) => "number",
            ValueHandle::BigInt(_) => "bigint",
            ValueHandle::Symbol(_) => "symbol",
            ValueHandle::Object(_) => "opaque",
        };
        let mut text = self.display(value)?;
        if text.len() > MAX_PREVIEW {
            text.truncate(text.floor_char_boundary(MAX_PREVIEW));
            text.push('…');
        }
        Ok(json!({"kind": kind, "value": text}))
    }

    fn display(&self, value: ValueHandle) -> Result<String, ExecutionError<io::Error>> {
        display(
            value,
            |id| self.realm.with_string(id, string),
            |id| self.realm.with_bigint(id, integer),
        )
    }
}

// Several bindings can point into one script. Send its text to the
// history worker once so it can replace ranges with transcript links.
#[derive(Default)]
struct InspectedScripts {
    text: Vec<String>,
    bytes: usize,
}

impl InspectedScripts {
    fn locate(&mut self, bytes: &[u8], span: std::ops::Range<usize>) -> Option<Json> {
        if bytes.len() > MAX_SOURCE {
            return None;
        }
        let source = str::from_utf8(bytes).ok()?;
        let start = source.get(..span.start)?.encode_utf16().count();
        let end = start + source.get(span)?.encode_utf16().count();
        let script = if let Some(index) = self.text.iter().position(|s| s == source) {
            index
        } else {
            if bytes.len() > MAX_INSPECTED_SOURCE - self.bytes {
                return None;
            }
            self.bytes += bytes.len();
            self.text.push(source.to_owned());
            self.text.len() - 1
        };
        Some(json!({"script": script, "start": start, "end": end}))
    }
}

enum LogBinding {
    Handle(jillclimb::HandleId),
    Slot(ObjectId),
}

struct Browser;

impl Host for Browser {
    type Error = io::Error;

    fn cancelled(&self) -> bool {
        false
    }
}

implement_storage!(Browser);

impl ExtensionHost for Browser {
    async fn extension(
        request: HostDispatch<'_, Self>,
    ) -> io::Result<Option<HostResult<'_, Self>>> {
        let (_, service, call) = request.into_parts();
        if service != LOG {
            return Ok(None);
        }
        CONSOLE.with_borrow_mut(|text| {
            for (index, value) in call.values().enumerate() {
                if text.len() >= MAX_OUTPUT {
                    break;
                }
                if index != 0 {
                    append(text, " ");
                }
                let part = display(
                    value,
                    |_| {
                        call.string(jillclimb::HostInput::Argument(index))
                            .map(string)
                    },
                    |_| {
                        call.bigint(jillclimb::HostInput::Argument(index))
                            .map(|n| integer(n.negative(), n.limbs()))
                    },
                )
                .map_err(io::Error::other)?;
                append(text, &part);
            }
            append(text, "\n");
            Ok(Some(HostResult::Return(jillclimb::Immediate::Undefined)))
        })
    }
}

struct Bounded(Output);

impl SnapshotWriter for Bounded {
    type Error = io::Error;

    fn write(&mut self, atom: Atom) -> io::Result<()> {
        // The codec reserves at most eleven bytes for one field.
        if self.0.bytes().len() > MAX_SNAPSHOT - HEADER - 11 {
            return Err(io::Error::other("checkpoint exceeds 16 MiB"));
        }
        self.0.write(atom).map_err(Into::into)
    }
}

fn take<const N: usize>(input: &mut &[u8]) -> Result<[u8; N], String> {
    let (word, rest) = input
        .split_first_chunk()
        .ok_or("truncated browser checkpoint")?;
    *input = rest;
    Ok(*word)
}

// This worker has synchronous storage and logging and never needs more credit.
fn drive<T, E>(task: impl Future<Output = Result<T, E>>) -> Result<T, String>
where
    E: Display,
{
    match pin!(task).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(result) => result.map_err(message),
        Poll::Pending => Err("unexpected suspension in the browser worker".into()),
    }
}

fn message(error: impl Display) -> String {
    error.to_string()
}

fn bounded_text(mut text: String) -> String {
    if text.len() > MAX_OUTPUT {
        text.truncate(text.floor_char_boundary(MAX_OUTPUT));
        text.push_str("… [output truncated]");
    }
    text
}

fn append(text: &mut String, part: &str) {
    if text.len() > MAX_OUTPUT {
        return;
    }
    let room = MAX_OUTPUT - text.len();
    if part.len() <= room {
        text.push_str(part);
    } else {
        text.push_str(&part[..part.floor_char_boundary(room)]);
        text.push_str("… [output truncated]");
    }
}

// Keep formatting bounded before allocating UTF-8 or hexadecimal expansions.
fn preview_text(units: &[u16]) -> Json {
    let mut end = units.len().min(MAX_PREVIEW);
    if units.len() > end
        && (0xd800..=0xdbff).contains(&units[end - 1])
        && (0xdc00..=0xdfff).contains(&units[end])
    {
        end -= 1;
    }
    let mut preview = units[..end].to_vec();
    if end < units.len() {
        preview.push(0x2026);
    }
    // JSON strings in serde_json cannot represent lone JS surrogates.
    match String::from_utf16(&preview) {
        Ok(text) => text.into(),
        Err(_) => json!(preview),
    }
}

fn string(units: &[u16]) -> String {
    // Keep valid text verbatim, including literal backslashes. These escapes
    // distinguish lone surrogates from U+FFFD, but aren't a round-trip encoding.
    let mut text = String::with_capacity(units.len().min(MAX_OUTPUT));
    for scalar in char::decode_utf16(units.iter().copied()) {
        match scalar {
            Ok(ch) => text.push(ch),
            Err(error) => text.push_str(&format!("\\u{:04X}", error.unpaired_surrogate())),
        }
        // Give the caller one extra scalar to detect truncation.
        if text.len() > MAX_OUTPUT {
            break;
        }
    }
    text
}

fn integer(negative: bool, limbs: &[u32]) -> String {
    if let Some(n) = BigInt::new(negative, limbs).and_then(BigInt::as_i128) {
        return format!("{n}n");
    }
    let mut text = String::from(if negative { "-0x" } else { "0x" });
    for word in limbs.iter().rev().take(MAX_OUTPUT / 8 + 1) {
        text.push_str(&format!("{word:08x}"));
    }
    text.push('n');
    text
}

// As in the shell, displaying an object must never call guest code.
fn display<E>(
    value: ValueHandle,
    string: impl FnOnce(StringHandle) -> Result<String, E>,
    integer: impl FnOnce(BigIntHandle) -> Result<String, E>,
) -> Result<String, E> {
    Ok(match value {
        ValueHandle::Undefined => "undefined".into(),
        ValueHandle::Null => "null".into(),
        ValueHandle::Boolean(b) => b.to_string(),
        ValueHandle::Number(f64::INFINITY) => "Infinity".into(),
        ValueHandle::Number(f64::NEG_INFINITY) => "-Infinity".into(),
        ValueHandle::Number(n) => n.to_string(),
        ValueHandle::String(id) => return string(id),
        ValueHandle::BigInt(id) => return integer(id),
        ValueHandle::Object(_) => "[object]".into(),
        ValueHandle::Symbol(_) => "[symbol]".into(),
    })
}
