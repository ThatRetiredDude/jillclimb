//! Read Test262 declarations and probe prerequisites apart from the subject.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, TryReserveError};
use std::error::Error;
use std::io::Write;

use jillclimb::{
    CompileOptions, ExecutionError, ExtensionHost, Fault, Host, Kind, Node, Policy, Realm, Value,
    ValueHandle, compile, parse,
};
use jillclimb_host::{Deadline, conformance_policy, run};

use Identity::{Function, Getter};

// Callable identities for new and partially implemented API families.
// The probes check presence. Only the actual subject can test behavior.
const CALLABLES: &[Identity<'static>] = &[
    Function("Array.from"),
    Function("Array.fromAsync"),
    Function("Array.isArray"),
    Function("Array.prototype.map"),
    Function("Array.prototype.toReversed"),
    Function("Array.prototype.toSorted"),
    Function("Array.prototype.toSpliced"),
    Getter("ArrayBuffer.prototype.immutable"),
    Function("ArrayBuffer.prototype.resize"),
    Function("ArrayBuffer.prototype.sliceToImmutable"),
    Function("ArrayBuffer.prototype.transfer"),
    Function("ArrayBuffer.prototype.transferToFixedLength"),
    Function("ArrayBuffer.prototype.transferToImmutable"),
    Function("AsyncDisposableStack"),
    Function("Atomics.pause"),
    Function("Date.prototype.toGMTString"),
    Function("DisposableStack"),
    Function("Error.isError"),
    Function("FinalizationRegistry"),
    Function("Intl.Collator"),
    Function("Intl.DateTimeFormat"),
    Function("Intl.DisplayNames"),
    Function("Intl.DurationFormat"),
    Function("Intl.ListFormat"),
    Function("Intl.Locale"),
    Function("Intl.NumberFormat"),
    Function("Intl.PluralRules"),
    Function("Intl.RelativeTimeFormat"),
    Function("Intl.Segmenter"),
    Function("Intl.getCanonicalLocales"),
    Function("Intl.supportedValuesOf"),
    Function("Iterator"),
    Function("Iterator.concat"),
    Function("Iterator.from"),
    Function("Iterator.prototype.chunks"),
    Function("Iterator.prototype.drop"),
    Function("Iterator.prototype.filter"),
    Function("Iterator.prototype.flatMap"),
    Function("Iterator.prototype.includes"),
    Function("Iterator.prototype.join"),
    Function("Iterator.prototype.map"),
    Function("Iterator.prototype.take"),
    Function("Iterator.prototype.toArray"),
    Function("Iterator.prototype.windows"),
    Function("Iterator.zip"),
    Function("Iterator.zipKeyed"),
    Function("JSON.isRawJSON"),
    Function("JSON.rawJSON"),
    Function("Map.groupBy"),
    Function("Map.prototype.getOrInsert"),
    Function("Map.prototype.getOrInsertComputed"),
    Function("Math.f16round"),
    Function("Math.sumPrecise"),
    Function("Number.parseFloat"),
    Function("Number.parseInt"),
    Function("Object.groupBy"),
    Function("Object.hasOwn"),
    Function("Object.prototype.hasOwnProperty"),
    Function("Promise.allKeyed"),
    Function("Promise.allSettledKeyed"),
    Function("Promise.try"),
    Function("Promise.withResolvers"),
    Function("RegExp.escape"),
    Function("Set.prototype.intersection"),
    Function("Set.prototype.union"),
    Function("ShadowRealm"),
    Function("SuppressedError"),
    Function("Temporal.Duration"),
    Function("Temporal.Instant"),
    Function("Temporal.PlainDate"),
    Function("Temporal.PlainDateTime"),
    Function("Temporal.PlainMonthDay"),
    Function("Temporal.PlainTime"),
    Function("Temporal.PlainYearMonth"),
    Function("Temporal.ZonedDateTime"),
    Function("Uint8Array.fromBase64"),
    Function("Uint8Array.fromHex"),
    Function("Uint8Array.prototype.setFromBase64"),
    Function("Uint8Array.prototype.setFromHex"),
    Function("Uint8Array.prototype.toBase64"),
    Function("Uint8Array.prototype.toHex"),
    Function("WeakMap.prototype.getOrInsert"),
    Function("WeakMap.prototype.getOrInsertComputed"),
    Function("WeakRef"),
];

// Pinned Test262 locale declarations, reduced to human languages. The
// subject checks regional variants, extensions and language-specific behavior.
const LANGUAGES: &[&str] = &[
    "ar", "de", "en", "es", "fa", "fr", "gv", "hi", "it", "ja", "ko", "ln", "pl", "pt", "si", "sl",
    "sr", "sv", "th", "tr", "zh",
];
const SERVICES: &[&str] = &[
    "Intl.Collator",
    "Intl.DateTimeFormat",
    "Intl.DisplayNames",
    "Intl.DurationFormat",
    "Intl.ListFormat",
    "Intl.NumberFormat",
    "Intl.PluralRules",
    "Intl.RelativeTimeFormat",
    "Intl.Segmenter",
];
// ECMA-402 Intl.supportedValuesOf enumeration keys concern these services.
const ENUMERATED: &[&str] = &[
    "Intl.Collator",
    "Intl.DateTimeFormat",
    "Intl.DisplayNames",
    "Intl.NumberFormat",
    "Intl.RelativeTimeFormat",
];

/// Only missing prerequisites can veto a runtime match. No presence probe
/// can establish support, bypass evaluation or grant credit.
pub struct Support {
    missing: Vec<Intrinsic>,
    languages: BTreeMap<&'static str, BTreeSet<&'static str>>,
}

impl Support {
    /// Presence probes share an isolated realm. Each language probe has
    /// a fresh realm. None receives subject input or service grants.
    pub fn probe(mut report: impl Write, mut locales: impl Write) -> Result<Self, Box<dyn Error>> {
        let policy = conformance_policy();
        let host = Probe(Deadline::default());
        let realm = Realm::new(&host, &policy);
        let evaluate = |source: &str| boolean_probe(&host, &realm, &policy, source);
        if !evaluate(&Function("Object.keys").source())?
            || evaluate(&Function("Object.absent").source())?
        {
            return Err("invalid callable presence controls".into());
        }
        let mut missing = Vec::new();
        writeln!(report, "intrinsic\tavailable")?;
        for identity in CALLABLES {
            let name = identity.name();
            let present = evaluate(&identity.source())?;
            writeln!(report, "{name}\t{present}")?;
            if !present {
                missing.push(Intrinsic::new(name));
            }
        }
        report.flush()?;
        let mut languages = BTreeMap::new();
        let mut any = BTreeSet::new();
        let mut enumerated: BTreeSet<_> = LANGUAGES.iter().copied().collect();
        writeln!(locales, "service\tlanguage\tlookup\tresolved")?;
        for &service in SERVICES {
            let mut supported = BTreeSet::new();
            for &language in LANGUAGES {
                let lookup = language_probe(service, language, LanguageProbe::Lookup)?;
                let resolved = language_probe(service, language, LanguageProbe::Resolve)?;
                writeln!(locales, "{service}\t{language}\t{lookup}\t{resolved}")?;
                if lookup == language && resolved.split('-').next() == Some(language) {
                    supported.insert(language);
                    any.insert(language);
                } else if ENUMERATED.contains(&service) {
                    enumerated.remove(language);
                }
            }
            languages.insert(service, supported);
        }
        locales.flush()?;
        languages.insert("Intl", any);
        languages.insert("Intl.supportedValuesOf", enumerated);
        Ok(Self { missing, languages })
    }

    /// Without a consumer declaration, enumeration requires all its services.
    pub fn missing(
        &self,
        esid: &str,
        features: &[&str],
        locales: &[&str],
    ) -> Result<Option<String>, Box<dyn Error>> {
        self.missing_in(esid, features, locales, "")
    }

    /// Check declared features, clauses, consumers and human languages.
    /// Any language missing from the preflight invalidates the run.
    pub fn missing_in(
        &self,
        esid: &str,
        features: &[&str],
        locales: &[&str],
        frontmatter: &str,
    ) -> Result<Option<String>, Box<dyn Error>> {
        let section = esid.strip_prefix("sec-").unwrap_or("").to_ascii_lowercase();
        let mut names = Vec::new();
        for intrinsic in &self.missing {
            if intrinsic.required(&section, features) {
                names.push(intrinsic.name.to_owned());
            }
        }
        if !locales.is_empty() {
            let service = service_for(&section, frontmatter);
            let supported = self.languages.get(service).ok_or("missing locale probes")?;
            for tag in locales {
                let language = tag.split_once('-').map_or(*tag, |(base, _)| base);
                if !LANGUAGES.contains(&language) {
                    return Err(format!("unprobed language {language}").into());
                }
                if !supported.contains(language) {
                    names.push(format!("{service}[{language}]"));
                }
            }
            names.sort_unstable();
            names.dedup();
        }
        if names.is_empty() {
            Ok(None)
        } else {
            Ok(Some(names.join(",")))
        }
    }
}

enum Identity<'a> {
    Function(&'a str),
    Getter(&'a str),
}

impl<'a> Identity<'a> {
    fn name(&self) -> &'a str {
        match self {
            Self::Function(name) | Self::Getter(name) => name,
        }
    }

    // Read the own descriptor so an inherited method or throwing getter
    // cannot impersonate a required function. Table names are simple ASCII.
    fn source(&self) -> String {
        let path = self.name();
        let field = match self {
            Self::Function(_) => "value",
            Self::Getter(_) => "get",
        };
        let (owner, key) = match path.rsplit_once('.') {
            Some((root, key)) => (format!("globalThis.{}", root.replace('.', "?.")), key),
            None => ("globalThis".to_owned(), path),
        };
        format!(
            include_str!("lib_cases/owner.js.in"),
            owner = owner,
            key = key,
            field = field
        )
    }
}

struct Intrinsic {
    name: &'static str,
    dotted: String,
    prototype: String,
}

impl Intrinsic {
    fn new(name: &'static str) -> Self {
        let dotted = name.to_ascii_lowercase();
        let prototype = format!(
            "properties-of-{}-prototype-object",
            dotted.replace('.', "-")
        );
        Self {
            name,
            dotted,
            prototype,
        }
    }

    fn required(&self, section: &str, features: &[&str]) -> bool {
        if features.contains(&self.name) || section == self.prototype {
            return true;
        }
        let section = section.strip_prefix("get-").unwrap_or(section);
        let Some(tail) = section.strip_prefix(&self.dotted) else {
            return false;
        };
        tail.is_empty() || tail.starts_with('.')
    }
}

enum LanguageProbe {
    Lookup,
    Resolve,
}

struct Probe(Deadline);

impl Host for Probe {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.0.cancelled()
    }
}

impl ExtensionHost for Probe {}

jillclimb_host::implement_storage!(Probe);

/// Borrow frontmatter lines without rewriting the source. The standard
/// line iterator handles LF and CRLF. Split any remaining lone CR too.
pub fn frontmatter_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().flat_map(|line| line.split('\r'))
}

/// Withhold credit for unobserved checks in ordinary positive tests.
pub fn skipped_checks(body: &str, flags: &[&str]) -> Result<Option<String>, Box<dyn Error>> {
    skipped_checks_with(body, flags, "")
}

/// Probe prerequisites independently of the subject, with exactly the
/// same optional shell globals. Setup alone never proves an assertion ran.
pub fn skipped_checks_with(
    body: &str,
    flags: &[&str],
    setup: &str,
) -> Result<Option<String>, Box<dyn Error>> {
    let start = body.trim_start();
    let global = (start.starts_with("if")
        || (start.starts_with("function") && body.contains("&&")))
        && body.contains("typeof");
    let members = !flags.contains(&"module")
        && body.contains("&&")
        && body.contains("if")
        && body.matches("this").nth(1).is_some();
    let locale =
        body.contains("resolvedOptions") && body.contains("indexOf") && body.contains("Intl.");
    let end = body.trim_end();
    let dormant = !flags.contains(&"async")
        && !flags.contains(&"module")
        && ((end.ends_with('}') && body.contains("function"))
            || (end.trim_end_matches(';').ends_with("()") && body.contains("async")));
    let methods = body.contains(".prototype[")
        && body.contains("assert.throws")
        && body.contains("TypeError")
        && (body.contains("null") || body.contains("undefined"))
        && (body.contains("].call(") || body.contains("].apply("));
    if !(global || members || locale || dormant || methods) || !body.contains("assert") {
        return Ok(None);
    }
    let policy = conformance_policy();
    let options = CompileOptions::default();
    let host = Probe(Deadline::default());
    let tree = run(parse(&host.0, body, options, &policy))?;
    let nodes = tree.nodes().ok_or("missing prerequisite syntax tree")?;
    let probe_realm = || -> Result<_, Box<dyn Error>> {
        let realm = Realm::new(&host, &policy);
        if !setup.is_empty() {
            let code = run(compile(&host.0, setup, options, &policy))?;
            run(realm.execute(&code))?;
        }
        Ok(realm)
    };
    if methods && let Some(names) = declared_methods(body, nodes) {
        let realm = probe_realm()?;
        let mut missing = Vec::new();
        for name in names {
            if !boolean_probe(&host, &realm, &policy, &Function(&name).source())? {
                missing.push(name);
            }
        }
        if !missing.is_empty() {
            return Ok(Some(missing.join(",")));
        }
    }
    if dormant && let Some(reason) = unobserved_assertions(body, nodes) {
        return Ok(Some(reason.to_owned()));
    }
    let member_guard;
    let (prefix, condition) = if members && let Some((left, right)) = terminal_members(body, nodes)
    {
        member_guard = format!("this.{left} && this.{right}");
        ("", member_guard.as_str())
    } else if (global || locale)
        && let Some(guard) = guarded_condition(body, nodes)
    {
        guard
    } else {
        return Ok(None);
    };
    let probe = format!(
        include_str!("lib_cases/prerequisite.js.in"),
        prefix = prefix,
        condition = condition
    );
    let realm = probe_realm()?;
    if boolean_probe(&host, &realm, &policy, &probe)? {
        Ok(None)
    } else {
        Ok(Some(format!("guard[{}]", condition.escape_debug())))
    }
}

fn boolean_probe(
    host: &Probe,
    realm: &Realm<'_, Probe>,
    policy: &Policy,
    source: &str,
) -> Result<bool, Box<dyn Error>> {
    let code = run(compile(&host.0, source, CompileOptions::default(), policy))?;
    let Value::Boolean(value) = run(realm.execute(&code))? else {
        return Err("missing boolean probe result".into());
    };
    Ok(value)
}

// Receiver checks enumerate constructor-to-method tables. An absent
// method can cause the expected TypeError before receiver validation.
// Require a literal table that the subject iterates, not arbitrary uses
// of a missing property. Never splice unchecked subject text into a probe.
fn declared_methods(body: &str, nodes: &[Node]) -> Option<BTreeSet<String>> {
    let declaration = nodes.get(nodes.last()?.first_child?.index())?;
    if !matches!(declaration.kind, Kind::Var | Kind::Let | Kind::Const) {
        return None;
    }
    let binding = nodes.get(declaration.first_child?.index())?;
    let name = nodes.get(binding.first_child?.index())?;
    let table = nodes.get(name.next?.index())?;
    if name.kind != Kind::BindingIdentifier || table.kind != Kind::Object {
        return None;
    }
    let mut iterated = false;
    for node in nodes {
        if node.kind == Kind::ForIn {
            let key = nodes.get(node.first_child?.index())?;
            let target = nodes.get(key.next?.index())?;
            if target.kind == Kind::Identifier
                && target.token.text(body)? == name.token.text(body)?
            {
                iterated = true;
            }
        }
    }
    if !iterated {
        return None;
    }
    let mut names = BTreeSet::new();
    let mut entry = table.first_child;
    while let Some(id) = entry {
        let property = nodes.get(id.index())?;
        entry = property.next;
        let key = nodes.get(property.first_child?.index())?;
        let array = nodes.get(key.next?.index())?;
        if property.kind != Kind::Property
            || key.kind != Kind::PropertyName
            || array.kind != Kind::Array
        {
            return None;
        }
        let constructor = simple_name(key.token.text(body)?)?;
        let mut method = array.first_child;
        while let Some(id) = method {
            let item = nodes.get(id.index())?;
            method = item.next;
            if item.kind != Kind::String {
                return None;
            }
            let member = simple_name(item.token.text(body)?)?;
            names.insert(format!("{constructor}.prototype.{member}"));
        }
    }
    Some(names)
}

fn simple_name(token: &str) -> Option<&str> {
    let name = match token.chars().next()? {
        quote @ ('\'' | '"') => token.strip_prefix(quote)?.strip_suffix(quote)?,
        _ => token,
    };
    let mut bytes = name.bytes();
    if !matches!(bytes.next()?, b'A'..=b'Z' | b'a'..=b'z' | b'_' | b'$')
        || !bytes.all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$'))
    {
        return None;
    }
    Some(name)
}

// Identify a call of assert or a method on assert. A mere reference
// to the identifier, even as an argument of another call, is insufficient.
fn assertion_call<'a>(body: &str, nodes: &'a [Node], node: &Node) -> Option<&'a Node> {
    if node.kind != Kind::Identifier || node.token.text(body)? != "assert" {
        return None;
    }
    let mut owner = nodes.get(node.parent?.index())?;
    if owner.kind == Kind::Member {
        owner = nodes.get(owner.parent?.index())?;
    }
    (owner.kind == Kind::Call && owner.span.start == node.span.start).then_some(owner)
}

// In the pinned scripts a final global feature check can guard additional
// assertions even after other assertions ran. Never replay the setup or
// probe a callback's receiver. Accept only two simple property reads.
fn terminal_members<'a>(body: &'a str, nodes: &[Node]) -> Option<(&'a str, &'a str)> {
    let mut branch = nodes.get(nodes.last()?.first_child?.index())?;
    while let Some(next) = branch.next {
        branch = nodes.get(next.index())?;
    }
    if branch.kind != Kind::If {
        return None;
    }
    let condition = nodes.get(branch.first_child?.index())?;
    let block_id = condition.next?;
    let block = nodes.get(block_id.index())?;
    if condition.kind != Kind::Binary
        || condition.token.text(body)? != "&&"
        || block.kind != Kind::Block
        || block.next.is_some()
    {
        return None;
    }
    let property = |member: &Node| {
        let base = nodes.get(member.first_child?.index())?;
        let key = nodes.get(base.next?.index())?;
        if member.kind != Kind::Member || base.kind != Kind::This || key.kind != Kind::PropertyName
        {
            return None;
        }
        simple_name(key.token.text(body)?)
    };
    let lhs = nodes.get(condition.first_child?.index())?;
    let left = property(lhs)?;
    let right = property(nodes.get(lhs.next?.index())?)?;
    // Decline when earlier code mentions either name or could directly
    // install a global. The selected pin's prelude installs neither member.
    for node in nodes.get(..branch.subtree_start as usize)? {
        let token = node.token.text(body)?;
        if node.kind == Kind::This
            || token == left
            || token == right
            || matches!(token, "globalThis" | "eval" | "Function")
            || token.contains('\\')
        {
            return None;
        }
    }
    for node in nodes.get(block.subtree_start as usize..block_id.index())? {
        let Some(call) = assertion_call(body, nodes, node) else {
            continue;
        };
        let mut ancestor = call.parent?;
        while ancestor != block_id {
            let parent = nodes.get(ancestor.index())?;
            if !matches!(
                parent.kind,
                Kind::ExpressionStatement | Kind::Block | Kind::ForOf
            ) {
                break;
            }
            ancestor = parent.parent?;
        }
        if ancestor == block_id {
            return Some((left, right));
        }
    }
    None
}

// No ordinary calls or observable completion handlers. In synchronous
// scripts an assertion thrown within an ignored async invocation only
// rejects its promise. A declaration alone never runs its function body.
fn unobserved_assertions(body: &str, nodes: &[Node]) -> Option<&'static str> {
    let mut next = nodes.last()?.first_child;
    let mut discarded = false;
    let mut asserted = false;
    while let Some(id) = next {
        let statement = nodes.get(id.index())?;
        next = statement.next;
        let subtree = nodes.get(usize::try_from(statement.subtree_start).ok()?..id.index())?;
        match statement.kind {
            Kind::FunctionDeclaration | Kind::AsyncFunctionDeclaration => {}
            Kind::ExpressionStatement => {
                let call = nodes.get(statement.first_child?.index())?;
                let mut function = nodes.get(call.first_child?.index())?;
                if call.kind != Kind::Call || function.next.is_some() {
                    return None;
                }
                while function.kind == Kind::Group {
                    function = nodes.get(function.first_child?.index())?;
                }
                if !matches!(
                    function.kind,
                    Kind::AsyncFunctionExpression | Kind::AsyncArrow
                ) {
                    return None;
                }
                discarded = true;
            }
            Kind::Var | Kind::Let | Kind::Const => {
                for node in subtree {
                    if !matches!(
                        node.kind,
                        Kind::Binding
                            | Kind::BindingIdentifier
                            | Kind::Identifier
                            | Kind::This
                            | Kind::String
                            | Kind::Number
                            | Kind::Boolean
                            | Kind::Null
                    ) {
                        return None;
                    }
                }
                continue;
            }
            _ => return None,
        }
        for node in subtree {
            asserted |= assertion_call(body, nodes, node).is_some();
        }
    }
    if !asserted {
        None
    } else if discarded {
        Some("discarded-async-assertions")
    } else {
        Some("uninvoked-assertions")
    }
}

fn guarded_condition<'a>(body: &'a str, nodes: &[Node]) -> Option<(&'a str, &'a str)> {
    let mut branch = nodes.get(nodes.last()?.first_child?.index())?;
    while matches!(
        branch.kind,
        Kind::FunctionDeclaration | Kind::Var | Kind::Let | Kind::Const
    ) {
        branch = nodes.get(branch.next?.index())?;
    }
    if branch.kind != Kind::If || branch.next.is_some() {
        return None;
    }
    let mut condition = nodes.get(branch.first_child?.index())?;
    let block = nodes.get(condition.next?.index())?;
    if block.kind != Kind::Block || block.next.is_some() || condition.kind != Kind::Binary {
        return None;
    }
    let mut asserted = false;
    for node in nodes {
        if node.kind == Kind::Identifier && node.token.text(body)? == "assert" {
            if node.span.start < block.span.start {
                return None;
            }
            asserted = true;
        }
    }
    if !asserted {
        return None;
    }

    let declarations = nodes.get(..usize::try_from(branch.subtree_start).ok()?)?;
    let predicate = nodes.get(declarations.len()..=branch.first_child?.index())?;
    if locale_membership(body, predicate, declarations) {
        let prefix = body.get(..usize::try_from(branch.span.start).ok()?)?;
        return Some((prefix, condition.span.text(body)?));
    }

    // A false left operand suffices. Never run the suffix or invoke
    // helper declarations during a global presence probe.
    if condition.token.text(body)? == "&&" {
        condition = nodes.get(condition.first_child?.index())?;
    }
    let left = nodes.get(condition.first_child?.index())?;
    let right = nodes.get(left.next?.index())?;
    let global = nodes.get(left.first_child?.index())?;
    if condition.kind != Kind::Binary
        || !matches!(condition.token.text(body)?, "===" | "!==" | "==" | "!=")
        || left.kind != Kind::Unary
        || left.token.text(body)? != "typeof"
        || global.kind != Kind::Identifier
        || right.kind != Kind::String
    {
        return None;
    }
    for node in declarations {
        if matches!(node.kind, Kind::Var | Kind::Let | Kind::Const)
            || node.token.text(body)? == global.token.text(body)?
        {
            return None;
        }
    }
    Some(("", condition.span.text(body)?))
}

// An optional Intl check can require the resolved locale to be in the
// requested list. Replay only simple data and constructor declarations.
fn locale_membership(body: &str, predicate: &[Node], declarations: &[Node]) -> bool {
    // list.indexOf(service.resolvedOptions().locale) != -1 in postorder.
    use Kind::{Binary, Call, Identifier, Member, Number, PropertyName, Unary};
    let shape = predicate.iter().map(|node| node.kind);
    if !shape.eq([
        Identifier,
        PropertyName,
        Member,
        Identifier,
        PropertyName,
        Member,
        Call,
        PropertyName,
        Member,
        Call,
        Number,
        Unary,
        Binary,
    ]) {
        return false;
    }
    let token = |i: usize| predicate.get(i)?.token.text(body);
    if token(1) != Some("indexOf")
        || token(4) != Some("resolvedOptions")
        || token(7) != Some("locale")
        || token(10) != Some("1")
        || token(11) != Some("-")
        || !matches!(token(12), Some("!==" | "!="))
    {
        return false;
    }
    let mut service = false;
    for node in declarations {
        match node.kind {
            Kind::New => {
                let Some(callee) = node.first_child.and_then(|id| declarations.get(id.index()))
                else {
                    return false;
                };
                if !callee
                    .span
                    .text(body)
                    .is_some_and(|name| SERVICES.contains(&name))
                {
                    return false;
                }
                service = true;
            }
            Kind::Var
            | Kind::Let
            | Kind::Const
            | Kind::Binding
            | Kind::BindingIdentifier
            | Kind::Identifier
            | Kind::String
            | Kind::Array
            | Kind::Member
            | Kind::PropertyName
            | Kind::Object
            | Kind::Property => {}
            _ => return false,
        }
    }
    service
}

fn language_probe(
    service: &str,
    language: &str,
    probe: LanguageProbe,
) -> Result<String, Box<dyn Error>> {
    let name = service.strip_prefix("Intl.").ok_or("invalid service")?;
    let options = if name == "DisplayNames" {
        "{localeMatcher:'lookup',type:'language'}"
    } else {
        "{localeMatcher:'lookup'}"
    };
    let expression = match probe {
        LanguageProbe::Lookup => format!(
            include_str!("lib_cases/supported_locales.js.in"),
            language = language,
            options = options
        ),
        LanguageProbe::Resolve => format!(
            include_str!("lib_cases/resolved_options.js.in"),
            language = language,
            options = options
        ),
    };
    let source = format!(
        include_str!("lib_cases/locale.js.in"),
        name = name,
        expression = expression
    );
    let policy = conformance_policy();
    let host = Probe(Deadline::default());
    let realm = Realm::new(&host, &policy);
    let code = run(compile(
        &host.0,
        &source,
        CompileOptions::default(),
        &policy,
    ))?;
    match run(realm.execute_value(&code)) {
        Ok(ValueHandle::String(id)) => {
            let text = realm.with_string(id, String::from_utf16)??;
            if !text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b','))
            {
                return Err("invalid locale probe result".into());
            }
            Ok(text)
        }
        Ok(ValueHandle::Undefined) => Ok("<undefined>".to_owned()),
        Ok(_) => Err("missing locale probe result".into()),
        Err(ExecutionError::Fault(Fault::Unsupported)) => Ok("<unsupported>".to_owned()),
        Err(error) => Err(error.into()),
    }
}

/// Match a single service named in the enumeration description. Ignore
/// other fields, including quotations of unrelated specification algorithms.
fn consumer(frontmatter: &str) -> Option<&'static str> {
    let mut lines = frontmatter_lines(frontmatter);
    let first = lines.find_map(|line| line.strip_prefix("description:"))?;
    let rest = lines.take_while(|line| line.is_empty() || line.starts_with([' ', '\t']));
    let mut found = None;
    for line in std::iter::once(first).chain(rest) {
        for word in line.split(|c: char| {
            c.is_ascii_whitespace() || (c.is_ascii_punctuation() && !matches!(c, '_' | '$'))
        }) {
            for &service in ENUMERATED {
                if service.strip_prefix("Intl.") == Some(word) {
                    if found.is_some_and(|other| other != service) {
                        return None;
                    }
                    found = Some(service);
                }
            }
        }
    }
    found
}

/// Require the consumer's languages for enumeration. Intl.Locale has
/// no supportedLocalesOf and still uses the union across all services.
fn service_for(section: &str, frontmatter: &str) -> &'static str {
    for &service in SERVICES {
        if let Some(tail) = section.strip_prefix(&service.to_ascii_lowercase())
            && (tail.is_empty() || tail.starts_with(['.', '-']))
        {
            return service;
        }
    }
    match section {
        "intl.supportedvaluesof" => consumer(frontmatter).unwrap_or("Intl.supportedValuesOf"),
        "collator-comparestrings" => "Intl.Collator",
        "createdatetimeformat"
        | "date-time-style-pattern"
        | "datetime-format-functions"
        | "formatdatetime"
        | "formatdatetimepattern"
        | "partitiondatetimepattern"
        | "partitiondatetimerangepattern" => "Intl.DateTimeFormat",
        "formatnumerichours"
        | "formatnumericunits"
        | "partitiondurationformatpattern"
        | "temporal.duration.prototype.tolocalestring" => "Intl.DurationFormat",
        "number-format-functions" | "torawprecision" | "bigint.prototype.tolocalestring" => {
            "Intl.NumberFormat"
        }
        "pluralruleselect" => "Intl.PluralRules",
        _ if section.starts_with("temporal.") && section.ends_with(".prototype.tolocalestring") => {
            "Intl.DateTimeFormat"
        }
        _ => "Intl",
    }
}
