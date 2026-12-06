//! Date interval parts through the public interpreter.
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

/// The formatter looks up the specific zone label at each instant,
/// preserving both sides of a forward transition in the range parts.
#[test]
fn seasonal_zone_labels() {
    exercise(
        r"
        var t = Date.UTC(2024, 2, 10, 7);
        var options = {timeZone:'US/Eastern', timeZoneName:'short', hourCycle:'h23', hour:'numeric'};
        var f = Intl.DateTimeFormat('en', options);
        options.timeZoneName = 'longGeneric';
        var g = Intl.DateTimeFormat('en', options);
        var r = f.formatRangeToParts(t-1, t);
        f.format(t-1) === '01 EST' && f.format(t) === '03 EDT' &&
            g.format(t-1) === '01 Eastern Time' && g.format(t) === '03 Eastern Time' &&
            r[2].source === 'startRange' && r[2].type === 'timeZoneName' &&
            r[2].value === 'EST' && r[r.length-1].source === 'endRange' &&
            r[r.length-1].value === 'EDT';
        ",
    );
}

/// Specific names can change without an offset change. Numeric names
/// continue to reflect the actual offset and locale digits.
#[test]
fn stable_offset() {
    exercise(
        r"
        var t = 717555600000;
        var options = {timeZone:'Europe/Lisbon', timeZoneName:'long', hourCycle:'h23', hour:'numeric'};
        var f = Intl.DateTimeFormat('en',options);
        options.timeZoneName = 'longOffset';
        var n = Intl.DateTimeFormat('en-u-nu-arab',options);
        f.formatToParts(t-1)[2].value === 'Western European Summer Time' &&
            f.formatToParts(t)[2].value === 'Central European Standard Time' &&
            n.formatToParts(t-1)[2].value === 'GMT+٠١:٠٠' &&
            n.formatToParts(t)[2].value === 'GMT+٠١:٠٠';
        ",
    );
}
