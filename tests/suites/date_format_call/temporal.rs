//! Temporal locale calls and date formatter operands through the public API.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value, compile,
};
use jillclimb_snapshot_examples::{Encoding, Output};
use jillclimb_temporal_test::check;

/// Plain wall time is preserved across skipped days and clock changes.
/// Instants are floor-rounded to milliseconds before applying the zone.
#[test]
fn wall_and_instant() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        r"
        var date = new Temporal.PlainDate(2011,12,30);
        var dt = new Temporal.PlainDateTime(2024,3,10,2,30);
        var time = new Temporal.PlainTime(23,59,59,999,999,999);
        var instant = new Temporal.Instant(-1n);
        var zone = new Temporal.ZonedDateTime(-1n,'US/Eastern');
        var parts = {hour:'numeric', minute:'numeric', second:'numeric',
                     fractionalSecondDigits:3, timeZoneName:'longOffset'};
        var loc = 'en-u-hc-h23';
        date.toLocaleString('en',{timeZone:'Pacific/Apia'}) === '12/30/2011' &&
        dt.toLocaleString(loc,{timeZone:'America/New_York'}) === '3/10/2024, 02:30:00' &&
        time.toLocaleString(loc,parts) === '23:59:59.999' &&
        instant.toLocaleString(loc,{timeZone:'+03:00'}) === '1/1/1970, 02:59:59' &&
        zone.toLocaleString(loc,parts) === '18:59:59.999 GMT-05:00' &&
        new Temporal.ZonedDateTime(0n,'+01:30').toLocaleString(loc) ===
            '1/1/1970, 01:30:00 GMT+1:30';
    ",
    );
}

/// Only fields relevant to the operand survive. Date/time styles exclude
/// incompatible plain brands, and partial dates require an exact calendar.
#[test]
fn components_and_styles() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        r"
        var ym = new Temporal.PlainYearMonth(2024,2);
        var md = new Temporal.PlainMonthDay(2,29);
        var locale = 'en-u-ca-iso8601-hc-h23';
        var f = Intl.DateTimeFormat(locale,{dateStyle:'full',timeStyle:'long'});
        var time = new Temporal.PlainTime(1,2,3);
        var a,b,c,d;
        try {ym.toLocaleString('en');} catch(e) {a=e;}
        try {md.toLocaleString(locale,{year:'numeric'});} catch(e) {b=e;}
        try {time.toLocaleString(locale,{dateStyle:'short',timeStyle:'short'});} catch(e) {c=e;}
        try {Intl.DateTimeFormat(locale,{timeStyle:'short'}).format(md);} catch(e) {d=e;}
        a instanceof RangeError && b instanceof TypeError && c instanceof TypeError &&
        d instanceof TypeError && ym.toLocaleString(locale) === '2024-02' &&
        md.toLocaleString(locale,{month:'long',day:'numeric'}) === 'February 29' &&
        f.format(ym) === '2024 February' && f.format(md) === 'February 29' &&
        f.format(time) === '01:02:03' && f.formatToParts(time)[0].type === 'hour';
    ",
    );
}

/// Branded operands bypass public properties and primitive conversion.
/// Durations and imitations of a Temporal prototype take the numeric path.
#[test]
fn brands() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        r"
        var f = Intl.DateTimeFormat('en',{year:'numeric'});
        var d = new Temporal.PlainDate(2024,1,1);
        var z = new Temporal.ZonedDateTime(0n,'UTC');
        var duration = new Temporal.Duration(1);
        var fake = Object.create(Temporal.PlainDate.prototype);
        function poison(){throw 17;}
        Object.defineProperty(d,Symbol.toPrimitive,{get:poison});
        Object.defineProperty(d,'calendarId',{get:poison});
        z.valueOf=poison;
        var count=0;
        duration.valueOf = fake.valueOf = function(){count++;return 0;};
        var direct,brand;
        try {f.format(z);} catch(e){direct=e;}
        try {Temporal.PlainTime.prototype.toLocaleString.call(d,{get length(){throw 18;}});}
        catch(e){brand=e;}
        direct instanceof TypeError && brand instanceof TypeError &&
        f.format(d)==='2024' && f.formatToParts(d)[0].value==='2024' &&
        f.formatRange(d,d)==='2024' && f.formatRangeToParts(d,d)[0].source==='shared' &&
        f.format(duration)==='1970' && f.format(fake)==='1970' && count===2;
    ",
    );
}

/// Both conversions precede the type and calendar checks. A calendar
/// mismatch on the first endpoint takes precedence over field selection.
#[test]
fn range_order() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        r"
        var f = Intl.DateTimeFormat('en',{hour:'numeric'});
        var date = new Temporal.PlainDate(2024,1,1);
        var wrong = new Temporal.PlainDate(2024,1,1,'japanese');
        var time = new Temporal.PlainTime(1);
        var log='',err=[];
        var a = {valueOf(){log+='a';return NaN;}};
        var b = {valueOf(){log+='b';throw date;}};
        try {f.formatRange(a,wrong);} catch(e){err[0]=e;}
        try {f.formatRangeToParts(wrong,b);} catch(e){err[1]=e;}
        try {f.formatRange(wrong,time);} catch(e){err[2]=e;}
        try {f.formatRange(wrong,date);} catch(e){err[3]=e;}
        try {f.formatRange(date,wrong);} catch(e){err[4]=e;}
        log==='ab' && err[0] instanceof TypeError && err[1]===date &&
        err[2] instanceof TypeError && err[3] instanceof RangeError &&
        err[4] instanceof TypeError;
    ",
    );
}

/// A zone override fails before string conversion or later getters.
/// Calendar mismatch checks follow the entire locale and option sequence.
#[test]
fn zoned_options() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        r"
        var z=new Temporal.ZonedDateTime(0n,'UTC','japanese');
        var log='',a,b,c;
        try {z.toLocaleString('en',{
          get hourCycle(){log+='h';return 'h23';},
          get timeZone(){log+='z';return {toString(){throw 1;}};},
          get year(){throw 2;}
        });} catch(e){a=e;}
        try {z.toLocaleString('en',{
          get timeZone(){log+='u';}, get timeStyle(){log+='t';}
        });} catch(e){b=e;}
        try {z.toLocaleString('en',{get timeZone(){throw z;}});} catch(e){c=e;}
        log==='hzut' && a instanceof TypeError && b instanceof RangeError && c===z;
    ",
    );
}

/// Plain date and partial-date reference days can lie outside `TimeClip`.
/// A fraction after the lower excluded midnight remains representable.
#[test]
fn boundaries() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        r"
        var first = new Temporal.PlainYearMonth(-271821,4);
        var last = new Temporal.PlainYearMonth(275760,9,'iso8601',30);
        var min = new Temporal.PlainDateTime(-271821,4,19,0,0,0,0,0,1);
        var max = new Temporal.PlainDateTime(275760,9,13,23,59,59,999,999,999);
        var f = Intl.DateTimeFormat('en-u-ca-iso8601',{timeZone:'+23:59'});
        var t = Intl.DateTimeFormat('en-u-hc-h23',{
            hour:'numeric',minute:'numeric',second:'numeric',fractionalSecondDigits:3
        });
        f.format(first)==='271822-04' && f.format(last)==='275760-09' &&
        t.format(min)==='00:00:00.000' && t.format(max)==='23:59:59.999';
    ",
    );
}

/// Restoring either encoding preserves explicit components, omitted
/// defaults, bound function identity, Temporal slots and spent fuel.
#[test]
fn snapshot() {
    let policy = Policy::default();
    let source = r"
        var locale='en-u-ca-iso8601-hc-h23';
        var empty=Intl.DateTimeFormat(locale);
        var explicit=Intl.DateTimeFormat(locale,{
            year:'numeric',month:'numeric',day:'numeric'
        });
        var time=new Temporal.PlainTime(1,2,3);
        var md=new Temporal.PlainMonthDay(2,9);
        var zone=new Temporal.ZonedDateTime(0n,'+01:30');
        var bound=empty.format;
        bound(0)===explicit.format(0);
    ";
    let next = run(compile(
        &Local,
        r"
        var caught;
        try {explicit.format(time);} catch(e){caught=e;}
        caught instanceof TypeError && empty.format===bound &&
        bound(time)==='01:02:03' && bound(md)===explicit.format(md) &&
        explicit.resolvedOptions().month==='2-digit' &&
        zone.toLocaleString(locale,{hour:'numeric',minute:'numeric'})==='01:30';
    ",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        check(&realm, source);
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for current in [&realm, &restored] {
            assert_eq!(run(current.execute(&next)).unwrap(), Value::Boolean(true));
        }
        let original = realm.snapshot(&mut Output::new(encoding)).unwrap();
        let resumed = restored.snapshot(&mut Output::new(encoding)).unwrap();
        assert_eq!(
            original.budget().used(Resource::Fuel),
            resumed.budget().used(Resource::Fuel)
        );
    }
}

/// Nested zoned option getters consume metered guest frames, with
/// uncatchable exhaustion in either preset on a small native stack.
#[test]
fn nested_getters() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = r"
          var z=new Temporal.ZonedDateTime(0n,'-03:00'), count=0;
          var options={hour:'numeric',hour12:false,get timeZone(){
              count++;
              if (count<128) z.toLocaleString('en',options);
          }};
          var result;
          try {result=z.toLocaleString('en',options);} catch(_) {count=-1;}
          count===128 && result==='21';
        ";
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            let realm = Realm::new(&Local, &Policy::permissive());
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
            for mut policy in [Policy::default(), Policy::permissive()] {
                policy.set(Resource::Frames, Limit::Finite(5));
                let limited = Realm::new(&Local, &policy);
                assert!(matches!(
                    run(limited.execute(&program)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Frames)))
                ));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Integer seconds accompany a minute and fraction. An hour with only
/// a second uses a distinct label, including in both sets of range parts.
#[test]
fn nonadjacent_fields() {
    let realm = Realm::new(&Local, &Policy::default());
    check(
        &realm,
        r"
        var t=new Temporal.PlainTime(12,0,1,5);
        var opts={minute:'numeric',fractionalSecondDigits:3};
        var f=Intl.DateTimeFormat('en',opts);
        var g=Intl.DateTimeFormat('en',{
            hour:'numeric',second:'2-digit',fractionalSecondDigits:3,dayPeriod:'narrow'
        });
        var earlier=new Temporal.PlainTime(12,0,0,5);
        var p=g.formatRangeToParts(earlier,t);
        var seconds='',joined='';
        for (var i=0;i<p.length;i++) {
            if (p[i].type==='second') seconds+=p[i].source+p[i].value;
            joined+=p[i].value;
        }
        f.resolvedOptions().second==='2-digit' && f.resolvedOptions().minute==='2-digit' &&
        f.format(t)==='00:01.005' && f.format(43201005)===t.toLocaleString('en',opts) &&
        g.resolvedOptions().second==='numeric' && g.resolvedOptions().minute===undefined &&
        g.format(t)==='12 in the afternoon (second: 1.005)' &&
        g.format(earlier)==='12 n (second: 0.005)' &&
        seconds==='startRange0endRange1' && g.formatRange(earlier,t)===joined;
    ",
    );
}
