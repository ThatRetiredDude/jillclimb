#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::io;

use jillclimb_host::{Local, conformance_policy, run};
use jillclimb_interpreter::{CompileOptions, Limit, Policy, Realm, Resource, Value, compile};
use jillclimb_support::{Support, frontmatter_lines, skipped_checks, skipped_checks_with};

/// Optional shell setup must actually make the probed predicate true.
/// It cannot prove that a dormant assertion executed.
#[test]
fn granted_prerequisites() -> Result<(), Box<dyn Error>> {
    let body = "if (typeof timeout == 'function') { assert.sameValue(timeout(), 1); }";
    let setup = "function timeout() { return 1; }";
    assert!(skipped_checks(body, &[])?.is_some());
    assert!(skipped_checks_with(body, &[], "const timeout = 1;")?.is_some());
    assert!(skipped_checks_with(body, &[], setup)?.is_none());
    assert!(skipped_checks_with("function f() { assert.sameValue(0, 1); }", &[], setup)?.is_some());
    Ok(())
}

/// Exact features, dotted clauses and prototype sections all reflect
/// the same public observations. A similar prefix is not a requirement.
#[test]
fn declared_prerequisites() -> Result<(), Box<dyn Error>> {
    let mut report = Vec::new();
    let support = Support::probe(&mut report, io::sink())?;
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
        assert_eq!(support.missing("", &[name], &[])?, expected);
        let section = format!("sec-{}", name.to_ascii_lowercase());
        assert_eq!(support.missing(&section, &[], &[])?, expected);
    }
    assert_eq!(inventory.get("Intl.Segmenter"), Some(&true));
    assert_eq!(
        support.missing(
            "sec-properties-of-intl-pluralrules-prototype-object",
            &[],
            &[]
        )?,
        support.missing("sec-Intl.PluralRules", &[], &[])?
    );
    assert_eq!(
        support.missing("sec-promise.allkeyedother", &[], &[])?,
        None
    );
    assert_eq!(support.missing("", &["joint-iteration"], &[])?, None);
    let mut expected = Vec::new();
    for name in ["Intl.ListFormat", "Promise.allKeyed"] {
        if !*inventory.get(name).ok_or("missing probe")? {
            expected.push(name);
        }
    }
    assert_eq!(
        support.missing("sec-promise.allkeyed", &["Intl.ListFormat"], &[])?,
        (!expected.is_empty()).then(|| expected.join(","))
    );
    Ok(())
}

/// Attempting construction produces the same `TypeError` for an absent
/// property and a real non-constructor. Only the latter can earn credit.
#[test]
fn non_constructor() -> Result<(), Box<dyn Error>> {
    let support = Support::probe(io::sink(), io::sink())?;
    let source = "
        try { new ({}).absent(); throw 1 } catch(e) { if (!(e instanceof TypeError)) throw e }
        try { new Object.keys(); throw 2 } catch(e) { if (!(e instanceof TypeError)) throw e }
        try { new Iterator.concat(); throw 3 } catch(e) { if (!(e instanceof TypeError)) throw e }
        typeof Iterator.concat === 'function';
    ";
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let code = run(compile(&Local, source, CompileOptions::default(), &policy))?;
    let available = support.missing("sec-iterator.concat", &[], &[])?.is_none();
    assert_eq!(run(realm.execute(&code))?, Value::Boolean(available));
    Ok(())
}

/// An incomplete public observation ledger invalidates the preflight.
#[test]
fn incomplete_report() {
    let mut short = [0; 32];
    let error = Support::probe(short.as_mut_slice(), io::sink())
        .err()
        .unwrap();
    assert_eq!(
        error.downcast_ref::<io::Error>().unwrap().kind(),
        io::ErrorKind::WriteZero
    );
    let error = Support::probe(io::sink(), short.as_mut_slice())
        .err()
        .unwrap();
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

/// A false prerequisite can skip all checks while returning normally.
/// Veto both guard polarities without mistaking other branches for skips.
#[test]
fn guarded_assertions() -> Result<(), Box<dyn Error>> {
    for condition in [
        "typeof absent === \"function\"",
        "typeof absent != 'undefined'",
        "typeof absent == 'function'",
        "typeof Intl !== 'object'",
    ] {
        let subject = format!("if ({condition})\n{{ assert.sameValue(0, 1); }}");
        let policy = Policy::default();
        let realm = Realm::new(&Local, &policy);
        let code = run(compile(
            &Local,
            &subject,
            CompileOptions::default(),
            &policy,
        ))?;
        assert_eq!(run(realm.execute(&code))?, Value::Undefined);
        assert_eq!(
            skipped_checks(&subject, &[])?,
            Some(format!("guard[{}]", condition.escape_debug()))
        );
    }
    for subject in [
        "if (typeof Math === 'object') { assert(true); }",
        "if (typeof Object != 'undefined') { assert(true); }",
        "if (typeof absent !== 'object') { assert(true); }",
        "if (typeof absent === 'function') { assert(false); } else { assert(true); }",
        "if (typeof absent === 'function') { assert(false); } assert(true);",
        "if (typeof absent === 'function') { throw 'assert'; }",
        "if (typeof absent === 'function' || true) { assert(true); }",
    ] {
        assert_eq!(skipped_checks(subject, &[])?, None, "{subject}");
    }
    Ok(())
}

/// Earlier success does not establish that additional assertions ran.
/// Either missing global vetoes the match in both script modes.
#[test]
fn partially_guarded_assertions() -> Result<(), Box<dyn Error>> {
    let policy = Policy::default();
    for condition in ["this.absent && this.Array", "this.Array && this.absent"] {
        let source = format!(
            "var seen = 0;
             function assert(value) {{ seen++; if (!value) throw 1; }}
             assert(true);
             if ({condition}) {{ for (var item of [0]) {{ assert(item); }} }}"
        );
        for strict in [false, true] {
            let options = CompileOptions {
                strict,
                ..CompileOptions::default()
            };
            let realm = Realm::new(&Local, &policy);
            let code = run(compile(&Local, &source, options, &policy))?;
            run(realm.execute(&code))?;
            let read = run(compile(&Local, "seen", options, &policy))?;
            assert_eq!(run(realm.execute(&read))?, Value::Number(1.0));
        }
        assert_eq!(
            skipped_checks(&source, &[])?,
            Some(format!("guard[{condition}]"))
        );
    }
    // The separate probe executes neither the setup nor the guarded block.
    let source = "setup(); if (this.absent /* note */ && this.Array) { assert.sameValue(1, 2); }";
    assert_eq!(
        skipped_checks(source, &[])?,
        Some("guard[this.absent && this.Array]".into())
    );
    assert_eq!(skipped_checks(source, &["module"])?, None);
    Ok(())
}

/// Local receivers, mutations, alternatives and uncalled assertions
/// cannot establish a skipped global prerequisite.
#[test]
fn unrelated_member_checks() -> Result<(), Box<dyn Error>> {
    for source in [
        "if (this.Object && this.Array) { assert(true); }",
        "if (this.absent && this.Array) { /* assert(false) */ }",
        "if (this.absent && this.Array) { use(assert); }",
        "if (this.absent && this.Array) { () => assert(false); }",
        "if (this.absent && this.Array) { if (false) assert(false); }",
        "if (this.absent && this.Array) { assert(false); } else { assert(true); }",
        "if (this.absent && this.Array) { assert(false); } assert(true);",
        "if (!this.absent && this.Array) { assert(true); }",
        "if (this.absent || this.Array) { assert(true); }",
        "if (this[choose()] && this.Array) { assert(true); }",
        "(function () { if (this.absent && this.Array) { assert(true); } })();",
        "var absent = true; if (this.absent && this.Array) { assert(true); }",
        "this.absent = true; if (this.absent && this.Array) { assert(true); }",
        "globalThis['absent'] = true; if (this.absent && this.Array) { assert(true); }",
    ] {
        assert_eq!(skipped_checks(source, &[])?, None, "{source}");
    }
    Ok(())
}

/// A skipped optional check may follow inert setup. Honor locale
/// resolution and stop probing an absent global before any suffix.
#[test]
fn guarded_setup() -> Result<(), Box<dyn Error>> {
    let setup = "function helper() { throw 1; }";
    let guarded = |name| {
        format!("{setup} if (typeof {name} != 'undefined' && helper()) {{ assert(false); }}")
    };
    assert!(skipped_checks(&guarded("absent"), &[])?.is_some());
    assert_eq!(skipped_checks(&guarded("Object"), &[])?, None);
    assert_eq!(skipped_checks(&guarded("helper"), &[])?, None);

    let membership = |locale| {
        format!(
            "var wanted = ['{locale}'];
         var sorter = new Intl.Collator(wanted, {{ localeMatcher: 'lookup' }});
         if (wanted.indexOf(sorter.resolvedOptions().locale) !== -1) {{ assert(true); }}"
        )
    };
    assert!(skipped_checks(&membership("qaa"), &[])?.is_some());
    assert_eq!(skipped_checks(&membership("en"), &[])?, None);
    assert_eq!(
        skipped_checks(&format!("{} assert(true);", membership("qaa")), &[])?,
        None
    );
    assert_eq!(
        skipped_checks(&format!("var x = fail(); {}", membership("qaa")), &[])?,
        None
    );
    Ok(())
}

/// A missing method and a genuine invalid receiver can both throw
/// `TypeError`. Require each declared method, even in mixed tables.
#[test]
fn receiver_prerequisites() -> Result<(), Box<dyn Error>> {
    let subject = |names| {
        format!(
            "const methods = {{ Array: [{names}] }};
         for (var key in methods) for (var name of methods[key]) {{
           assert.throws(TypeError, function() {{ Array.prototype[name].call(null); }});
         }}"
        )
    };
    assert_eq!(skipped_checks(&subject("'map'"), &[])?, None);
    assert_eq!(
        skipped_checks(&subject("'map', 'absent', 'absent'"), &[])?.as_deref(),
        Some("Array.prototype.absent")
    );
    // An inherited method cannot establish an own callable identity.
    assert_eq!(
        skipped_checks(&subject("'hasOwnProperty'"), &[])?.as_deref(),
        Some("Array.prototype.hasOwnProperty")
    );
    let unrelated = "var unused = {Array:['missing']};
                     assert.throws(TypeError, function(){ Array.prototype['missing'].call(null); });";
    assert_eq!(skipped_checks(unrelated, &[])?, None);
    assert_eq!(skipped_checks(&subject("\"'absent'\""), &[])?, None);
    Ok(())
}

/// Discarded rejections and uncalled functions cannot signal a failed
/// assertion to a synchronous script. Keep real invocations and handlers.
#[test]
fn unobserved_assertions() -> Result<(), Box<dyn Error>> {
    let inert = "var root = this; function check() { assert.sameValue(root, 0); }";
    let ignored = "(async function () { assert(false); })();";
    assert_eq!(
        skipped_checks(inert, &[])?.as_deref(),
        Some("uninvoked-assertions")
    );
    assert_eq!(
        skipped_checks(ignored, &[])?.as_deref(),
        Some("discarded-async-assertions")
    );
    assert_eq!(skipped_checks(ignored, &["async"])?, None);
    assert_eq!(skipped_checks(ignored, &["module"])?, None);
    assert_eq!(
        skipped_checks("(async () => { assert(false); })()", &[])?.as_deref(),
        Some("discarded-async-assertions")
    );
    for subject in [
        "function f() { return 'assert(false)'; }",
        "function f() { pass(assert); }",
        "function f() { assert(false); } f();",
        "var result = f(); function f() { assert(false); }",
        "(function () { assert(false); })();",
        "(async function () { assert(false); })().catch(report);",
        "assert(true); (async function () { assert(false); })();",
        "function f() {} if (Object.keys(f).length) { assert(false); }",
    ] {
        assert_eq!(skipped_checks(subject, &[])?, None, "{subject}");
    }
    Ok(())
}

/// Direct requests for each language must reproduce both columns. Only
/// a successful lookup and resolution together can satisfy a declaration.
#[test]
fn language_prerequisites() -> Result<(), Box<dyn Error>> {
    let mut report = Vec::new();
    let support = Support::probe(io::sink(), &mut report)?;
    let text = String::from_utf8(report)?;
    let mut rows = text.lines();
    assert_eq!(rows.next(), Some("service\tlanguage\tlookup\tresolved"));
    let policy = Policy::default();
    let direct = |service: &str, tag: &str| -> Result<String, Box<dyn Error>> {
        let source = format!(
            "const opt = {{localeMatcher: 'lookup'}};
             if ({service} === Intl.DisplayNames) opt.type = 'language';
             const found = {service}.supportedLocalesOf(['{tag}'], opt);
             const actual = new {service}('{tag}', opt).resolvedOptions().locale;
             found.join(',') + '|' + actual"
        );
        let realm = Realm::new(&Local, &policy);
        let code = run(compile(&Local, &source, CompileOptions::default(), &policy))?;
        let result = run(realm.execute(&code)).map_err(|e| format!("{service}({tag}): {e}"))?;
        let Value::String(id) = result else {
            return Err("missing language result".into());
        };
        Ok(realm.with_string(id, String::from_utf16)??)
    };
    let mut inventory = BTreeSet::new();
    let mut any = BTreeSet::new();
    let mut missing_enumerated = BTreeSet::new();
    let mut previous = ("", "");
    let mut count = 0;
    for row in rows {
        let columns: Vec<_> = row.split('\t').collect();
        let [service, language, lookup, resolved] = columns[..] else {
            return Err("invalid language row".into());
        };
        assert!((service, language) > previous);
        previous = (service, language);
        count += 1;
        inventory.insert(language);
        let section = format!("sec-{service}");
        let observed = direct(service, language)?;
        assert_eq!(observed, format!("{lookup}|{resolved}"));
        let supported = lookup == language && resolved.split('-').next() == Some(language);
        let expected = (!supported).then(|| format!("{service}[{language}]"));
        assert_eq!(
            support.missing(&section, &[], &[language, language])?,
            expected
        );
        if supported {
            any.insert(language);
        }
        if matches!(
            service,
            "Intl.Collator"
                | "Intl.DateTimeFormat"
                | "Intl.DisplayNames"
                | "Intl.NumberFormat"
                | "Intl.RelativeTimeFormat"
        ) {
            let description = format!("description: Uses {service}.");
            assert_eq!(
                support.missing_in("sec-Intl.supportedValuesOf", &[], &[language], &description)?,
                expected
            );
            if !supported {
                missing_enumerated.insert(language);
            }
        }
        if language == "en" {
            assert!(supported);
            assert!(direct(service, "qaa")?.starts_with('|'));
            assert!(direct(service, "en-ZZ")?.starts_with("en-ZZ|en"));
            assert_eq!(
                support.missing(&section, &[], &["en-US", "en-ZZ", "en-u-ca-gregory"])?,
                None
            );
        }
    }
    assert_eq!(count, 189);
    assert_eq!(inventory.len(), 21);
    let error = support.missing("", &[], &["qaa"]).unwrap_err();
    assert_eq!(error.to_string(), "unprobed language qaa");
    for language in inventory {
        for (clause, service) in [
            ("sec-collator-comparestrings", "sec-Intl.Collator"),
            (
                "sec-temporal.instant.prototype.tolocalestring",
                "sec-Intl.DateTimeFormat",
            ),
            ("sec-formatnumericunits", "sec-Intl.DurationFormat"),
            ("sec-Intl.NumberFormat-formatRange", "sec-Intl.NumberFormat"),
            ("sec-pluralruleselect", "sec-Intl.PluralRules"),
        ] {
            assert_eq!(
                support.missing(clause, &[], &[language])?,
                support.missing(service, &[], &[language])?
            );
        }
        assert_eq!(
            support.missing("sec-Intl.Locale", &[], &[language])?,
            (!any.contains(language)).then(|| format!("Intl[{language}]"))
        );
        assert_eq!(
            support.missing("sec-intl.supportedvaluesof", &[], &[language])?,
            missing_enumerated
                .contains(language)
                .then(|| format!("Intl.supportedValuesOf[{language}]"))
        );
    }
    Ok(())
}

/// Services cannot cover each other's missing locales. Only one distinct
/// consumer in the description can narrow the enumeration prerequisite.
#[test]
fn enumeration_consumers() -> Result<(), Box<dyn Error>> {
    let support = Support::probe(io::sink(), io::sink())?;
    let section = "sec-Intl.supportedValuesOf";
    let tags = ["en", "ar", "ko", "zh"];
    let all = support.missing(section, &[], &tags)?;
    let collator = support.missing("sec-Intl.Collator", &[], &tags)?;
    for separator in ["\n", "\r", "\r\n"] {
        let named = [
            "description: >",
            "  Collator (Intl.Collator).",
            "info: |",
            "  Intl.NumberFormat",
        ]
        .join(separator);
        assert_eq!(support.missing_in(section, &[], &tags, &named)?, collator);
        let ambiguous = ["description: Uses Collator", "  and NumberFormat."].join(separator);
        assert_eq!(support.missing_in(section, &[], &tags, &ambiguous)?, all);
    }
    for description in [
        "info: Uses NumberFormat.",
        "description: TestNumberFormat NumberFormat_ $NumberFormat NumberFormat2",
    ] {
        assert_eq!(support.missing_in(section, &[], &tags, description)?, all);
    }
    Ok(())
}

/// Every upstream quota is unlimited, including future additions.
/// The public policy for untrusted programs must still have finite defaults.
#[test]
fn upstream_quotas_are_unlimited() {
    let original = Policy::default();
    let upstream = conformance_policy();
    for &resource in Resource::ALL {
        assert!(matches!(original.limit(resource), Limit::Finite(_)));
        assert_eq!(upstream.limit(resource), Limit::Unlimited, "{resource:?}");
    }
}
