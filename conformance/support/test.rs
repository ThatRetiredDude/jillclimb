#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::BTreeMap;
use std::error::Error;
use std::io;

use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};
use support::{Support, frontmatter_lines};

/// Exact features, dotted clauses and prototype sections all reflect
/// the same public observations. A similar prefix is not a requirement.
#[test]
fn declared_prerequisites() -> Result<(), Box<dyn Error>> {
    let mut report = Vec::new();
    let support = Support::probe(&mut report)?;
    let text = String::from_utf8(report)?;
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("intrinsic\tavailable"));
    let mut inventory = BTreeMap::new();
    let mut previous = "";
    for line in lines {
        let (name, value) = line.split_once('\t').ok_or("invalid probe row")?;
        assert!(name > previous);
        previous = name;
        let present = value.parse::<bool>()?;
        inventory.insert(name, present);
        let expected = if present { None } else { Some(name.to_owned()) };
        assert_eq!(support.missing("", &[name]), expected);
        let section = format!("sec-{}", name.to_ascii_lowercase());
        assert_eq!(support.missing(&section, &[]), expected);
    }
    assert_eq!(inventory.get("Intl.Segmenter"), Some(&true));
    assert_eq!(
        support.missing("sec-properties-of-intl-pluralrules-prototype-object", &[]),
        support.missing("sec-Intl.PluralRules", &[])
    );
    assert_eq!(support.missing("sec-promise.allkeyedother", &[]), None);
    assert_eq!(support.missing("", &["joint-iteration"]), None);
    let mut expected = Vec::new();
    for name in ["Intl.ListFormat", "Promise.allKeyed"] {
        if !*inventory.get(name).ok_or("missing probe")? {
            expected.push(name);
        }
    }
    assert_eq!(
        support.missing("sec-promise.allkeyed", &["Intl.ListFormat"]),
        (!expected.is_empty()).then(|| expected.join(","))
    );
    Ok(())
}

/// Attempting construction produces the same `TypeError` for an absent
/// property and a real non-constructor. Only the latter can earn credit.
#[test]
fn non_constructor() -> Result<(), Box<dyn Error>> {
    let support = Support::probe(io::sink())?;
    let source = "
        try { new ({}).absent(); throw 1 } catch(e) { if (!(e instanceof TypeError)) throw e }
        try { new Object.keys(); throw 2 } catch(e) { if (!(e instanceof TypeError)) throw e }
        try { new Iterator.concat(); throw 3 } catch(e) { if (!(e instanceof TypeError)) throw e }
        typeof Iterator.concat === 'function';
    ";
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let code = run(compile(&Local, source, CompileOptions::default(), &policy))?;
    let available = support.missing("sec-iterator.concat", &[]).is_none();
    assert_eq!(run(realm.execute(&code))?, Value::Boolean(available));
    Ok(())
}

/// An incomplete public observation ledger invalidates the preflight.
#[test]
fn incomplete_report() {
    let mut short = [0; 32];
    let error = Support::probe(short.as_mut_slice()).err().unwrap();
    assert_eq!(
        error.downcast_ref::<io::Error>().unwrap().kind(),
        io::ErrorKind::WriteZero
    );
}

/// Frontmatter fields must be visible with any YAML line break. A
/// CRLF between phase and type must not introduce an extra blank line.
#[test]
fn line_breaks() {
    let fields = [
        "esid: sec-function.prototype.tostring",
        "includes: [helper.js]",
        "features:",
        "  - test",
        "negative:",
        "  phase: runtime",
        "  type: TypeError",
    ];
    for separator in ["\r", "\r\n", "\n"] {
        let text = fields.join(separator);
        assert!(frontmatter_lines(&text).eq(fields));
    }
    assert!(frontmatter_lines("a\rb\r\n\nc").eq(["a", "b", "", "c"]));
}
