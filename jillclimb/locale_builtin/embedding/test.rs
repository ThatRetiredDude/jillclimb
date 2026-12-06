//! Locale methods through compiled scripts and independent realms.
#![forbid(unsafe_code)]
#![cfg(test)]

use host::{Local, run};
use jillclimb::{CompileOptions, Policy, Realm, Value, compile};

fn isolated(source: &str) {
    let input = source.to_owned();
    let program = run(compile(
        &Local,
        &input,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    drop(input);
    for policy in [Policy::default(), Policy::permissive()] {
        let result = run(Realm::new(&Local, &policy).execute(&program)).unwrap();
        assert_eq!(result, Value::Boolean(true));
    }
}

/// All seven methods read the Locale's slots. Returned lists and records
/// are fresh, writable and independent of overrides on the guest object.
#[test]
fn explicit_preferences() {
    isolated(
        r#"
        const loc = new Intl.Locale("ar-EG-u-ca-islamicc-co-phonebk-fw-fri-hc-h11-nu-thai");
        Object.defineProperty(loc, "calendar", { get: function() { throw 7; } });
        const list = loc.getCalendars();
        list[0] = "changed";
        const week = loc.getWeekInfo();
        week.weekend[0] = 99;
        const fresh = loc.getWeekInfo();
        loc.getCalendars()[0] === "islamic-civil" && list !== loc.getCalendars()
            && loc.getCollations()[0] === "phonebk"
            && loc.getHourCycles()[0] === "h11" && loc.getNumberingSystems()[0] === "thai"
            && loc.getTextInfo().direction === "rtl" && loc.getTimeZones()[0] === "Africa/Cairo"
            && fresh.firstDay === 5 && fresh.weekend[0] === 5 && fresh.weekend[1] === 6
            && fresh.weekend.length === 2 && Object.keys(fresh).length === 2
    "#,
    );
}

/// Regional overrides can change hours and week data. Time zones use
/// only an explicit region and text direction uses the writing system.
#[test]
fn regional_preferences() {
    isolated(
        r#"
        const island = new Intl.Locale("en-SJ-u-rg-uszzzz");
        const sub = new Intl.Locale("en-u-sd-gbsct");
        const unknown = new Intl.Locale("zzzzz-Qaaa-ZZ");
        const dir = unknown.getTextInfo();
        const normal = new Intl.Locale("fr-CA");
        island.getTimeZones()[0] === "Arctic/Longyearbyen"
            && island.getHourCycles()[0] === "h12" && island.getWeekInfo().firstDay === 7
            && sub.getTimeZones() === undefined && sub.getWeekInfo().firstDay === 1
            && unknown.getTimeZones().length === 0 && dir.direction === undefined
            && Object.prototype.hasOwnProperty.call(dir, "direction")
            && normal.getCalendars()[0] === "gregory" && normal.getNumberingSystems()[0] === "latn"
            && normal.getHourCycles()[0] === "h23" && normal.getTextInfo().direction === "ltr"
    "#,
    );
}

/// Integer conversion cannot consult the mutable prototype. Language
/// aliases are applied before overrides and conversion follows getter order.
#[test]
fn nested_options() {
    isolated(
        r#"
        let log = "";
        BigInt.prototype.toString = function() { throw 5; };
        const input = { toString() { log += "t"; return "sh-UK"; } };
        const loc = new Intl.Locale(input, {
            get language() { log += "l"; return "de"; },
            get variants() { log += "v"; return { toString() { log += "s"; return 1901n; } }; },
            get firstDayOfWeek() { log += "w"; return 5n; },
            get numeric() { log += "n"; return {}; }
        });
        log === "tlvswn" && loc.toString() === "de-Latn-GB-1901-u-fw-fri-kn"
            && loc.getWeekInfo().firstDay === 5 && loc.maximize() !== loc
    "#,
    );
}

/// A throw from a getter propagates unchanged and prevents later getters.
#[test]
fn failed_options() {
    isolated(
        r#"
        let reason={}, seen=0, caught;
        const options={
            get language() { seen+=1; return "en"; },
            get script() { throw reason; },
            get calendar() { seen+=1; }
        };
        try {new Intl.Locale("de", options);} catch (e) {caught=e;}
        const loc = new Intl.Locale("zh-TW");
        loc.toString = function() {throw reason;};
        const copy = new Intl.Locale(loc);
        caught === reason && seen === 1 && copy.maximize().toString() === "zh-Hant-TW"
    "#,
    );
}

/// A keyword with no type is present, including when "true" was
/// omitted by canonicalization. Do not substitute regional defaults.
#[test]
fn explicit_empty_keyword() {
    isolated(
        r#"
        const loc = new Intl.Locale("en-u-ca-true-co-hc-kn-nu");
        loc.getCalendars()[0] === "" && loc.getCalendars().length === 1
            && loc.getCollations()[0] === "" && loc.getHourCycles()[0] === ""
            && loc.getNumberingSystems()[0] === "" && Reflect.get(loc, "numeric")
    "#,
    );
}
