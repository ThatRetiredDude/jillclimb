//! Temporal formatting through the public compiler and independent realms.

#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, compile,
};
use jillclimb_temporal_test::check;

/// Every brand uses its original slots for JSON. Supplying an argument or
/// replacing the instance's toString method cannot change the result.
#[test]
fn string_and_json() {
    let realm = Realm::new(&Local, &Policy::default());
    for (args, expected) in [
        (
            "Duration(1,2,3,4,5,6,7,8,9,1)",
            "P1Y2M3W4DT5H6M7.008009001S",
        ),
        ("Instant(-1n)", "1969-12-31T23:59:59.999999999Z"),
        ("PlainDate(-1,1,1)", "-000001-01-01"),
        ("PlainTime(12,34,56,780)", "12:34:56.78"),
        ("PlainDateTime(10000,2,3,4,5)", "+010000-02-03T04:05:00"),
        (
            "PlainYearMonth(1999,12,'gregory',20)",
            "1999-12-20[u-ca=gregory]",
        ),
        ("PlainMonthDay(2,29)", "02-29"),
        (
            "ZonedDateTime(0n,'+07:15')",
            "1970-01-01T07:15:00+07:15[+07:15]",
        ),
    ] {
        let script = format!(
            "var v = new Temporal.{args}; var s = v.toString();
             v.toString = function() {{ throw 1 }};
             s === '{expected}' && v.toJSON(null) === s"
        );
        check(&realm, &script);
    }
}

/// Rounding precedes wall-time and offset lookup. A carry may change the
/// day or cross a daylight saving transition.
#[test]
fn rounding() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "new Temporal.PlainTime(23,59,59,999,999,999).toString({
             fractionalSecondDigits:3, roundingMode:'ceil'}) === '00:00:00.000'",
        "new Temporal.PlainDateTime(1999,12,31,23,59,59,999,999,999).toString({
             smallestUnit:'minutes',roundingMode:'halfExpand'}) === '2000-01-01T00:00'",
        "new Temporal.Instant(-1n).toString({smallestUnit:'second',timeZone:'UTC'})
             === '1969-12-31T23:59:59+00:00'",
        "new Temporal.ZonedDateTime(1710053999999999999n,'America/New_York').toString({
             smallestUnit:'second', roundingMode:'ceil'}) === '2024-03-10T03:00:00-04:00[America/New_York]'",
        "new Temporal.Instant(0n).toString({timeZone:new Temporal.ZonedDateTime(5n,'-03:30')})
             === '1969-12-31T20:30:00-03:30'",
        "new Temporal.PlainTime(2,3,4,5).toString({
             fractionalSecondDigits:1,smallestUnit:'microseconds'}) === '02:03:04.005000'",
        "new Temporal.PlainTime(0,0,0,125).toString({
             fractionalSecondDigits:2.9,roundingMode:'halfEven'}) === '00:00:00.12'",
        "try { new Temporal.PlainDateTime(275760,9,13,23,59,59,999).toString({
             fractionalSecondDigits:0,roundingMode:'ceil'}); false } catch (e) { e instanceof RangeError }",
    ] {
        check(&realm, script);
    }
}

/// Full precision preserves unbalanced duration fields even when nine
/// digits are requested. Reduced precision balances before formatting.
#[test]
fn duration_precision() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        "const duration = new Temporal.Duration(0,0,0,1,24);
         duration.toString() === 'P1DT24H' &&
         duration.toString({ fractionalSecondDigits: 9 }) === 'P1DT24H0.000000000S' &&
         duration.toString({smallestUnit:'nanoseconds'}) === 'P1DT24H0.000000000S' &&
         duration.toString({ fractionalSecondDigits: 8 }) === 'P2DT0.00000000S'",
    );
    check(
        &realm,
        "new Temporal.Duration(0,0,0,0,0,0,0,-500).toString({
            smallestUnit:'second',roundingMode:'halfCeil'}) === 'PT0S'",
    );
}

/// Getters and their string conversions occur in alphabetical order.
/// A getter can modify options that have not yet been read.
#[test]
fn option_order() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        "
        const z = new Temporal.ZonedDateTime(0n,'UTC');
        let events = '';
        function option(mark, s) {
            events += mark;
            return {toString() { events += '.'; return s }};
        }
        const o = {
            get timeZoneName() { return option('Z','critical') },
            get smallestUnit() { return option('S','minute') },
            get roundingMode() { return option('R','ceil') },
            get offset() { return option('O','never') },
            get fractionalSecondDigits() { return option('F','auto') },
            get calendarName() { return option('C','critical') }
        };
        z.toString(o) === '1970-01-01T00:00[!UTC][!u-ca=iso8601]' &&
        events === 'C.F.O.R.S.Z.'",
    );
    check(
        &realm,
        "const tm = new Temporal.PlainTime(0,0,59);
         const inherited = {get fractionalSecondDigits() {
             this.roundingMode='ceil'; this.smallestUnit='minute'; return 1
         }};
         tm.toString(Object.create(inherited)) === '00:01'",
    );
}

/// Zone getters run after recognized unit names, even when the category
/// will be rejected. Unknown names stop the read before any zone access.
#[test]
fn validation_order() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "const i=new Temporal.Instant(0n);
         try { i.toString({smallestUnit:'day',get timeZone(){throw 42}}); false }
         catch(e) { e === 42 }",
        "try { i.toString({smallestUnit:'auto',get timeZone(){throw 43}}); false }
         catch(e) { e === 43 }",
        "try { i.toString({smallestUnit:'day',timeZone:null}); false }
         catch(e) { e instanceof RangeError }",
        "try { i.toString({smallestUnit:'invalid',get timeZone(){throw 44}}); false }
         catch(e) { e instanceof RangeError }",
        "const z=new Temporal.ZonedDateTime(0n,'UTC');
         try { z.toString({smallestUnit:'hour',timeZoneName:{toString(){throw 45}}}); false }
         catch(e) { e === 45 }",
        "try { z.toString({calendarName:'bad',get offset(){throw 46}}); false }
         catch(e) { e instanceof RangeError }",
        "try { Temporal.Instant.prototype.toString.call(z,{get fractionalSecondDigits(){throw 47}}); false }
         catch(e) { e instanceof TypeError }",
    ] {
        check(&realm, script);
    }
}

/// Fraction digits require a Number or text 'auto'. Coercing an object
/// to a number or undefined cannot create an optional numeric argument.
#[test]
fn invalid_options() {
    let realm = Realm::new(&Local, &Policy::default());
    for (constructor, options, error) in [
        ("PlainTime()", "null", "TypeError"),
        ("PlainTime()", "false", "TypeError"),
        ("PlainTime()", "{fractionalSecondDigits:-0.1}", "RangeError"),
        ("PlainTime()", "{fractionalSecondDigits:NaN}", "RangeError"),
        (
            "PlainTime()",
            "{fractionalSecondDigits:Infinity}",
            "RangeError",
        ),
        (
            "PlainTime()",
            "{ fractionalSecondDigits: 10 }",
            "RangeError",
        ),
        ("PlainTime()", "{fractionalSecondDigits:'2'}", "RangeError"),
        (
            "PlainTime()",
            "{fractionalSecondDigits:{toString(){return 2}}}",
            "RangeError",
        ),
        (
            "PlainTime()",
            "{fractionalSecondDigits:{toString(){}}}",
            "RangeError",
        ),
        ("PlainTime()", "{roundingMode:Symbol()}", "TypeError"),
        (
            "Instant(0n)",
            "{timeZone:{toString(){throw 1}}}",
            "TypeError",
        ),
        ("Duration()", "{smallestUnit:'minute'}", "RangeError"),
        (
            "ZonedDateTime(0n,'UTC')",
            "{timeZoneName:'always'}",
            "RangeError",
        ),
        (
            "ZonedDateTime(0n,'UTC')",
            "{offset:'critical'}",
            "RangeError",
        ),
    ] {
        check(
            &realm,
            &format!(
                "try {{ new Temporal.{constructor}.toString({options}); false }}
             catch(e) {{ e instanceof {error} }}"
            ),
        );
    }
}

/// Reentrant option getters use guest frames with or without optional
/// quotas. Frame exhaustion cannot be caught by guest code.
#[test]
fn nested_option_getters() {
    let script = "
        const t = new Temporal.PlainTime(1,2,3);
        let depth = 128;
        const opts = {get smallestUnit(){
            if(depth>0) { depth-=1; t.toString(opts) }
            return 'minute'
        }};
        try { t.toString(opts) === '01:02' && depth === 0 }
        catch(e) { false }";
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            check(&Realm::new(&Local, &Policy::permissive()), script);
            for mut policy in [Policy::default(), Policy::permissive()] {
                policy.set(Resource::Frames, Limit::Finite(4));
                let realm = Realm::new(&Local, &policy);
                let program =
                    run(compile(&Local, script, CompileOptions::default(), &policy)).unwrap();
                assert!(matches!(
                    run(realm.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
