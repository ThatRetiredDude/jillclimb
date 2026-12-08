//! Temporal addition through the public compiler and VM.

#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_host::Local;
use jillclimb_interpreter::{Policy, Realm};
use jillclimb_temporal_test::check;

/// Calendar addition regulates the target month before adding days.
/// Signed fractional days truncate on a date and carry on a date-time.
#[test]
fn addition() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "const d=Temporal.PlainDate.from('2024-01-31'); d.add('P1M1D').equals('2024-03-01')",
        "d.subtract('PT25H').equals('2024-01-30') && d.toPlainDateTime().subtract('PT25H').equals('2024-01-29T23:00')",
        "d.toPlainYearMonth().subtract({ years: 23, months: 1 }).equals('2000-12')",
        "Temporal.PlainTime.from('23:59:59.999999999').add('P2YT0.000000001S').equals('00:00')",
        "new Temporal.Instant(-1n).subtract({ nanoseconds: -1 }).epochNanoseconds===0n",
        "Temporal.Duration.from('PT23H').add('PT2H').hours===25",
        "Temporal.Duration.from('P1D').subtract('PT25H').toString()==='-PT1H'",
        "Temporal.PlainDate.from('2020-09-11[u-ca=coptic]').add('P13M').equals('2021-09-11[u-ca=coptic]')",
    ] {
        check(&realm, script);
    }
}

/// Zoned date units follow wall time across daylight saving transitions.
/// Fixed units and zero additions preserve the instant in a fold.
#[test]
fn transitions() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "const z=Temporal.ZonedDateTime.from('2024-03-09T12:00[America/New_York]'); z.add('P1D').hour===12 && z.add('PT24H').hour===13",
        "z.until(z.add('P1D')).hours===23 && z.add('P1D').subtract('P1D').equals(z)",
        "const t=Temporal.ZonedDateTime.from('2024-11-03T01:00-05:00[US/Eastern]'); t.subtract('PT0S').equals(t) && t.subtract('PT1H').offset==='-04:00'",
    ] {
        check(&realm, script);
    }
}

/// A duration is converted first. Only methods that accept an overflow
/// option can observe it. An abrupt completion preserves the original value.
#[test]
fn options_and_errors() {
    let realm = Realm::new(&Local, &Policy::default());
    for script in [
        "const d=Temporal.PlainDate.from('2024-02-29'); let reads=''; const input={get years(){reads+='Y';return 1}}; const opts={get overflow(){reads+='O';return {toString(){reads+='C';return 'reject'}}}};try{d.add(input,opts);false}catch(e){e instanceof RangeError && reads==='YOC'}",
        "reads='';try{d.subtract({ get days(){throw d} },opts);false}catch(e){e===d && reads===''}",
        "try{d.toPlainYearMonth().add('P1D',{get overflow(){throw 41}});false}catch(e){e===41}",
        "try{d.toPlainYearMonth().add('P1W');false}catch(e){e instanceof RangeError}",
        "try{Temporal.Duration.from('P1M').add('P1D');false}catch(e){e instanceof RangeError}",
        "try{new Temporal.Instant(0n).add('P1D');false}catch(e){e instanceof RangeError}",
        "try{new Temporal.Instant(8640000000000000000000n).add({ nanoseconds: 1 });false}catch(e){e instanceof RangeError}",
        "new Temporal.Instant(1n).add({ nanoseconds: 2 },opts).epochNanoseconds===3n && reads===''",
        "Temporal.PlainTime.from('01:00').add(input,opts).hour===1 && reads==='Y'",
        "Temporal.Duration.from('PT1H').add('PT1H',null).hours===2",
    ] {
        check(&realm, script);
    }
}
