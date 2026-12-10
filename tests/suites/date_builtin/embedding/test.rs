//! Date semantics exercised through compilation and isolated execution.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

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

/// Both entry points preserve their coercion hints and parse a real instant
/// without a clock grant. Equal invalid dates must not count as a match.
#[test]
fn short_year_dates() {
    exercise(
        r"
        const hints = [];
        const input = { [Symbol.toPrimitive](hint) {
            hints.push(hint);
            return hint === 'string' ? '12/31/69' : '69 dEc 31';
        } };
        const parsed = Date.parse(input);
        const constructed = new Date(input).getTime();
        hints.join() === 'string,default' &&
            parsed === -86400000 && constructed === parsed &&
            new Date('0/1/1').getUTCFullYear() === 2000 &&
            Date.parse('1 JAN 50') === -631152000000 &&
            new Date('4/30/49').getUTCFullYear() === 2049 &&
            new Date('0049-04-30').getUTCFullYear() === 49 &&
            Date.parse('275760/9/13') === 8640000000000000 &&
            Number.isNaN(Date.parse('275760/9/14')) &&
            Number.isNaN(new Date('31/1/70').getTime());
    ",
    );
}

/// All locale entries precede the first option. Both the first matching
/// locale and a later fallback format the instant captured before mutation.
#[test]
fn captured_date() {
    exercise(
        r"
        var date = new Date(0), log = '', first = 'fr';
        var locales = {length: 2};
        Object.defineProperty(locales, '0', {get: function(){
            log += 'a';
            locales[1] = { toString(){ log += 'b'; return 'eng-US-u-hc-h24'; } };
            return first;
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
        var french = date.toLocaleTimeString(locales, options);
        var matched = date.getTime() === 3000 && log === 'abcdefghi' && french === '7:00:00,0 PM';
        date.setTime(0);
        log = '';
        first = 'qaa';
        var fallback = date.toLocaleTimeString(locales, options);
        matched && date.getTime() === 3000 && log === 'abcdefghi' && fallback === '7:00:00.0 PM';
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

/// An inherited ISO method receives the original object. A nonfinite
/// primitive skips the lookup even when its proxy would otherwise throw.
#[test]
fn intercepted_iso_method() {
    exercise(
        r#"
        let trace = "", value = 8;
        const parent = new Proxy({}, {
            get(t, k, r) {
                if (r !== object || k !== "toISOString") throw 1;
                trace += "G";
                return function() {
                    if (this !== object || arguments.length !== 0) throw 2;
                    trace += "I";
                    return 9;
                };
            }
        });
        const object = Object.create(parent);
        Object.defineProperty(object, Symbol.toPrimitive, {
            value(hint) {
                if (hint !== "number" || this !== object) throw 3;
                trace += "N"; return value;
            }
        });
        Object.defineProperty(object, "toJSON", {value: Date.prototype.toJSON});
        Reflect.get = function() { throw 4; };
        if (JSON.stringify(object) !== "9") throw 5;
        value = Infinity;
        JSON.stringify(object) === "null" && trace === "NGIN";
    "#,
    );
}

/// A constructor revoked by its prototype trap succeeds with an object
/// prototype and throws only if it must resolve a realm default.
#[test]
fn revoked_constructor() {
    exercise(
        r#"
        const proto = {};
        function make(result) {
            const pair = Proxy.revocable(function(){}, {
                get(t, k, r) {
                    if (k !== 'prototype' || r !== pair.proxy) throw 1;
                    pair.revoke(); return result;
                }
            });
            return Reflect.construct(Date, [17], pair.proxy);
        }
        let rejected = false;
        try { make(null); } catch(e) { rejected = e instanceof TypeError; }
        const date = make(proto);
        rejected && Object.getPrototypeOf(date) === proto && Date.prototype.getTime.call(date) === 17;
    "#,
    );
}

/// The constructor and parser share year-first forms and decimal precision.
/// A T delimiter still requires padded calendar and clock fields.
#[test]
fn year_first_clock() {
    exercise(
        r#"
        const input = "1969-12-31 18:30:0.05-0530";
        Date.parse(input) === 50 && new Date(input).getTime() === 50 &&
            Date.parse("1970-01-01T00:00:00.05Z") === 50 &&
            Number.isNaN(Date.parse("1970-1-1T0:0"));
    "#,
    );
}

/// Invalid dates preserve callback writes for setUTCDate. Full-year setters
/// instead rebuild from the epoch captured before argument conversion.
#[test]
fn date_setters_capture_before_conversion() {
    exercise(
        r"
        function check(method, value, expected, after) {
            const d = new Date(NaN);
            const arg = { valueOf() { d.setTime(1); return value; } };
            return Object.is(d[method](arg), expected) && d.getTime() === after;
        }
        check('setUTCDate', 1, NaN, 1) &&
            check('setUTCFullYear', 1970, 0, 0) &&
            check('setYear', 70, 0, 0);
    ",
    );
}
