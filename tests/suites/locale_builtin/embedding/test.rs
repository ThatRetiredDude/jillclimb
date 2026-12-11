//! Locale methods through compiled scripts and independent realms.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Policy, Realm, Value, compile};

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

/// An explicit numbering system wins. Otherwise distinct CLDR preferences
/// start with the `NumberFormat` default and never consult guest properties.
#[test]
fn numbering_system_preference() {
    isolated(
        r#"
        const NF = Intl.NumberFormat;
        const get = Intl.Locale.prototype.getNumberingSystems;
        const options = {localeMatcher: "lookup"};
        const names = ["zh-Hant-TW", "sr-Latn", "en-IN-x-u-nu-thai", "zz-Qaaa-ZZ",
            "ar", "ar-SA", "hi-IN", "ar-SS", "AR-ss-1901", "ar-SS-u-ca-islamic", "ar-SS-x-u-nu-latn"];
        for (const name of names) {
            const expected = NF.supportedLocalesOf(name, options).length
                ? new NF(name, options).resolvedOptions().numberingSystem : "latn";
            const list = get.call(new Intl.Locale(name));
            if (list[0] !== expected || new Set(list).size !== list.length) throw name;
        }
        if (get.call(new Intl.Locale("ar")).join() !== "latn,arab" ||
            get.call(new Intl.Locale("ar-SA")).join() !== "arab" ||
            get.call(new Intl.Locale("hi-IN")).join() !== "latn,deva" ||
            get.call(new Intl.Locale("hi-u-nu-latn")).join() !== "latn")
            throw "unexpected preferences";
        const percent = new NF("ar-SA-u-nu-latn", {style: "percent"});
        if (percent.formatToParts(0.12).find(part => part.type === "percentSign").value !== "٪")
            throw "unexpected percent sign";
        const regional = new Intl.Locale("ar-SS");
        const explicit = new Intl.Locale("ar-SS-u-nu-latn");
        const loc = new Intl.Locale("zz-u-nu-arab", {numberingSystem: "unknown"});
        Object.defineProperty(loc, "numberingSystem", {get() { throw 1; }});
        Object.defineProperty(Intl, "NumberFormat", {get() { throw 2; }});
        const first = get.call(loc);
        first[0] = "changed";
        const fresh = get.call(loc);
        get.call(regional)[0] = "changed";
        fresh.length === 1 && fresh[0] === "unknown" && first !== fresh
            && regional.numberingSystem === undefined && get.call(regional)[0] === "arab"
            && get.call(explicit)[0] === "latn"
            && get.call(new Intl.Locale("zz-Qaaa-ZZ"))[0] === "latn"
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

/// Ordinary inherited accessors see the original branded receiver.
/// A child of that object has no Locale slots of its own.
#[test]
fn ordinary_accessors() {
    isolated(
        r#"
        const loc = new Intl.Locale("iw-Hebr-UK-rouse-1901-u-ca-islamicc-co-phonebk-fw-fri-hc-h12-kf-upper-kn-nu-latn");
        let rejected = false;
        try { Object.create(loc).language; } catch (e) { rejected = e instanceof TypeError; }
        const tag = loc.baseName;
        const valid = loc.language === "he" && loc.script === "Hebr" && loc.region === "GB"
            && loc.variants === "1901-rouse" && loc.calendar === "islamic-civil"
            && loc.collation === "phonebk" && loc.firstDayOfWeek === "fri"
            && loc.hourCycle === "h12" && loc.caseFirst === "upper" && loc.numeric
            && loc.numberingSystem === "latn";
        Object.defineProperty(loc, "region", { get: function() { throw 4; } });
        valid && rejected && tag === "he-Hebr-GB-1901-rouse" && new Intl.Locale(loc).region === "GB"
    "#,
    );
}

/// Coercing primitive options exposes one shared wrapper to all getters.
/// Omitting options avoids every inherited option on Object.prototype.
#[test]
fn options_receiver() {
    isolated(
        r#"
        let wrapper, same = false;
        Object.defineProperty(Number.prototype, "language", { get: function() {
            wrapper = this;
            this.variants = "1901";
            return "de";
        } });
        Object.defineProperty(Number.prototype, "region", { get: function() {
            same = this === wrapper && this.valueOf() === 7;
            return "DE";
        } });
        const loc = new Intl.Locale("en", 7);
        Object.defineProperty(Object.prototype, "language", { get: function() { throw 3; } });
        same && loc.baseName === "de-DE-1901" && new Intl.Locale("fr").language === "fr"
    "#,
    );
}

/// The English sort orders are selectable and returned in fresh arrays.
/// Unmatched locales use the specified fallback unless a keyword is present.
#[test]
fn collation_orders() {
    isolated(
        r#"
        const english = new Intl.Locale("en-US-u-kn");
        Object.defineProperty(english, "collation", { get() { throw 1; } });
        const first = english.getCollations();
        first[0] = "changed";
        const orders = english.getCollations();
        const fallback = new Intl.Locale("zzzzz").getCollations();
        const explicit = new Intl.Locale("en-u-co-eor", { collation: "PHONEBK" }).getCollations();
        let usable = true;
        for (let i = 0; i < orders.length; i++) {
            const c = Intl.Collator("en", { collation: orders[i] });
            if (c.resolvedOptions().collation !== orders[i]) usable = false;
        }
        usable && orders.length === 2 && orders[0] === "emoji" && orders[1] === "eor"
            && fallback.length === 2 && fallback[0] === "emoji" && fallback[1] === "eor"
            && explicit.length === 1 && explicit[0] === "phonebk"
    "#,
    );
}

/// The language accessor returns the literal undetermined subtag.
/// Keyword slots use canonical spelling even for converted option values.
#[test]
fn canonical_keyword_slots() {
    isolated(
        r#"
        const loc = new Intl.Locale("und", { collation: NaN, numberingSystem: NaN });
        loc.language === "und" && loc.toString() === "und-u-co-nan-nu-nan"
            && loc.collation === "nan" && loc.getCollations()[0] === "nan"
            && loc.numberingSystem === "nan" && loc.getNumberingSystems()[0] === "nan"
    "#,
    );
}
