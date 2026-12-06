//! Read Test262 declarations and probe prerequisites apart from the subject.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::error::Error;
use std::io::Write;

use host::run;
use jillclimb::{CompileOptions, ExtensionHost, Host, Policy, Realm, Value, compile};

use Identity::{Function, Getter};

// Callable identities for new and partially implemented API families.
// The probes check presence. Only the actual subject can test behavior.
const CALLABLES: &[Identity] = &[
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

/// Only missing identities can veto a runtime match. No presence probe
/// can establish support, bypass evaluation or grant credit.
pub struct Support {
    missing: Vec<Intrinsic>,
}

impl Support {
    /// All probes share one isolated, capability-free realm before the
    /// first case. No part of a subject or its metadata is an input.
    pub fn probe(mut report: impl Write) -> Result<Self, Box<dyn Error>> {
        let policy = Policy::default();
        let realm = Realm::new(&Probe, &policy);
        let evaluate = |source: &str| -> Result<bool, Box<dyn Error>> {
            let code = run(compile(&Probe, source, CompileOptions::default(), &policy))?;
            let Value::Boolean(value) = run(realm.execute(&code))? else {
                return Err("missing boolean probe result".into());
            };
            Ok(value)
        };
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
        Ok(Self { missing })
    }

    /// Use only explicit feature names and specification sections. Track
    /// every unmet prerequisite in the order of the fixed inventory.
    pub fn missing(&self, esid: &str, features: &[&str]) -> Option<String> {
        let section = esid.strip_prefix("sec-").unwrap_or("").to_ascii_lowercase();
        let mut names = Vec::new();
        for intrinsic in &self.missing {
            if intrinsic.required(&section, features) {
                names.push(intrinsic.name);
            }
        }
        if names.is_empty() {
            None
        } else {
            Some(names.join(","))
        }
    }
}

enum Identity {
    Function(&'static str),
    Getter(&'static str),
}

impl Identity {
    fn name(&self) -> &'static str {
        match self {
            Self::Function(name) | Self::Getter(name) => name,
        }
    }

    // Read the own descriptor so an inherited method or throwing getter
    // cannot impersonate a required function. Every name comes from above.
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
            "{owner} !== undefined && typeof Object.getOwnPropertyDescriptor({owner}, '{key}')?.{field} === 'function'"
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

struct Probe;

impl Host for Probe {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl ExtensionHost for Probe {}

host::implement_storage!(Probe);

/// Borrow frontmatter lines without rewriting the source. The standard
/// line iterator handles LF and CRLF. Split any remaining lone CR too.
pub fn frontmatter_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().flat_map(|line| line.split('\r'))
}
