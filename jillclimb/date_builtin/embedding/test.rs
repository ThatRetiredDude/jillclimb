//! Date semantics exercised through compilation and isolated execution.
#![cfg(test)]
#![forbid(unsafe_code)]

use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

fn exercise(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Integer-to-string conversion is intrinsic even when the argument is
/// an object returning a nonzero `BigInt` and the guest poisons the prototype.
#[test]
fn parse_integer() {
    exercise(
        r"
        var hints = '';
        var input = {};
        input[Symbol.toPrimitive] = function(hint) {
            hints += hint;
            return 2020n;
        };
        BigInt.prototype.toString = function() { throw 12; };
        var caught = false;
        try { new Date(input); } catch (err) { caught = err instanceof TypeError; }
        caught && Date.parse(input) === 1577836800000 && hints === 'defaultstring' &&
            Date.parse(1970n) === 0;
    ",
    );
}

/// All locale entries precede the first option. A getter can mutate
/// the Date, but this call formats the captured instant.
#[test]
fn captured_date() {
    exercise(
        r"
        var date = new Date(0), log = '';
        var locales = {length: 2};
        Object.defineProperty(locales, '0', {get: function(){
            log += 'a';
            locales[1] = { toString(){ log += 'b'; return 'eng-US-u-hc-h24'; } };
            return 'fr';
        }});
        var options = {
            get localeMatcher(){ log += 'c'; date.setTime(3000); return 'lookup'; },
            get hour12(){ log += 'd'; return { valueOf(){ throw 1; } }; },
            get hourCycle(){ log += 'e'; return { toString(){log += 'f'; return 'h23';} }; },
            get timeZone(){ log += 'g'; return 'America/New_York'; },
            get fractionalSecondDigits(){
                log += 'h'; return { valueOf(){ log += 'i'; return 1; } };
            },
            hour: 'numeric', minute: 'numeric', second: 'numeric'
        };
        var result = date.toLocaleTimeString(locales, options);
        date.getTime() === 3000 && log === 'abcdefghi' && result === '7:00:00.0 PM';
    ",
    );
}

/// A primitive wrapper becomes observable at the first inherited getter.
/// Later callbacks must receive the same object and its changed properties.
#[test]
fn inherited_options() {
    exercise(
        r"
        var saved;
        Object.defineProperty(Number.prototype, 'localeMatcher', {get: function(){
            saved = this;
            this.hourCycle = 'h23';
            return undefined;
        }});
        Object.defineProperty(Number.prototype, 'timeZone', {get: function(){
            if (saved !== this) throw 1;
            return '+0530';
        }});
        var text = new Date(0).toLocaleTimeString('en', 42);
        saved.valueOf() === 42 && text === '05:30:00';
    ",
    );
}

/// Invalid instants access neither argument. A later invalid locale
/// must be checked before options, and thrown guest values retain identity.
#[test]
fn option_failures() {
    exercise(
        r"
        var d = new Date(0);
        var bad = {get length(){throw d;}, get hour(){throw d;}};
        var a = new Date(NaN).toLocaleString(bad,bad);
        var b,c,e;
        try {d.toLocaleDateString(['en', 'bad_tag'],bad);} catch (err) { b=err; }
        try {d.toLocaleDateString('en',bad);} catch (err) { c=err; }
        try {d.toLocaleDateString('en',{hour:{toString(){}}});} catch (err) { e=err; }
        a === 'Invalid Date' && b instanceof RangeError && c === d && e instanceof RangeError;
    ",
    );
}

/// Construction selects a prototype after argument conversion. Generic
/// toJSON then performs its own conversion before resolving the ISO method.
#[test]
fn date_property_order() {
    exercise(
        r#"
        let trace = "", obj;
        const proto = {
            toJSON: Date.prototype.toJSON,
            valueOf() { trace += "V"; return 0; },
            get toISOString() {
                if (this !== obj) throw 1;
                trace += "G";
                return function() {
                    if (this !== obj || arguments.length !== 0) throw 2;
                    trace += "I";
                    return Date.prototype.getTime.call(this);
                };
            }
        };
        const ctor = Date.bind(null);
        Object.defineProperty(ctor, "prototype", {
            get() { trace += "P"; return proto; }
        });
        const input = {valueOf() { trace += "A"; return 42; }};
        obj = Reflect.construct(Date, [input], ctor);
        JSON.stringify(obj) === "42" && trace === "APVGI";
    "#,
    );
}
