//! Date interval parts through the public interpreter.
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

/// Both dates contribute their day. The longer common date fields and
/// the literals linking them to the interval have a shared source.
#[test]
fn date_fields_and_sources() {
    exercise(
        r"
        var opts = {year:'numeric',month:'short',day:'numeric'};
        var f = Intl.DateTimeFormat('en', opts);
        var x = Date.UTC(2024,1,28);
        var y = Date.UTC(2024,1,29);
        var z = Date.UTC(2024,2,1);
        var p = f.formatRangeToParts(y,x);
        var shared = '', start = '', end = '', joined = '';
        for (var i=0; i<p.length; i++) {
            joined += p[i].value;
            if (p[i].source === 'shared') shared += p[i].value;
            if (p[i].source === 'startRange') start += p[i].value;
            if (p[i].source === 'endRange') end += p[i].value;
        }
        opts.weekday = 'short';
        var week = Intl.DateTimeFormat('en',opts);
        shared === 'Feb  – , 2024' && start === '29' && end === '28' &&
            f.formatRange(y,x) === joined && joined === 'Feb 29 – 28, 2024' &&
            f.formatRange(y,z) === 'Feb 29 – Mar 1, 2024' &&
            week.formatRange(x,y) === 'Wed, Feb 28 – Thu, Feb 29, 2024';
        ",
    );
}

/// Equal rendered month initials and two-digit years can represent
/// distinct dates. Each stays attached to its own endpoint.
#[test]
fn ambiguous_date_labels() {
    exercise(
        r"
        var f = Intl.DateTimeFormat('en', {month:'narrow',day:'numeric',year:'2-digit'});
        var x = Date.UTC(1970, 0, 9);
        var y = Date.UTC(1970, 5, 9);
        var z = Date.UTC(2070, 0, 9);
        var a = f.formatRangeToParts(x,y);
        var b = f.formatRangeToParts(x,z);
        f.format(x) === f.format(y) && f.format(y) === f.format(z) &&
            f.formatRange(x,y) === 'J 9 – J 9, 70' &&
            f.formatRange(x,z) === 'J 9, 70 – J 9, 70' &&
            a[0].source === 'startRange' && a[4].source === 'endRange' &&
            a[a.length-1].source === 'shared' &&
            b[4].source === 'startRange' && b[b.length-1].source === 'endRange';
        ",
    );
}

/// Day-first and year-first calendars retain their native field order.
/// A shared era following numeric dates also appears just once.
#[test]
fn calendar_intervals() {
    exercise(
        r"
        var x = Date.UTC(2024,2,9);
        var y = Date.UTC(2024,2,10);
        var z = Date.UTC(2024,2,11);
        var h = Intl.DateTimeFormat('en-u-ca-hebrew');
        var iso = Intl.DateTimeFormat('en-u-ca-iso8601',{dateStyle:'medium'});
        var j = Intl.DateTimeFormat('en-u-ca-japanese');
        h.formatRange(x,y) === '29 – 30 Adar I 5784' &&
            h.formatRange(y,z) === '30 Adar I – 1 Adar II 5784' &&
            iso.formatRange(y,z) === '2024 Mar 10 – 11' &&
            j.formatRange(y,z) === '3/10/6 – 3/11/6 R';
        ",
    );
}

/// A common date and period can be shared for a time interval. Crossing
/// noon retains distinct periods even when the zone remains unchanged.
#[test]
fn time_intervals() {
    exercise(
        r"
        var f = Intl.DateTimeFormat('en', {
            day:'numeric',month:'short',hour:'numeric',minute:'numeric',timeZoneName:'short'
        });
        var p = f.formatRangeToParts(0, 3600000);
        f.formatRange(0,3600000) === 'Jan 1, 12:00 – 1:00 AM UTC' &&
            p[0].source === 'shared' && p[4].source === 'startRange' &&
            p[p.length-1].source === 'shared' &&
            f.formatRange(0,43200000) === 'Jan 1, 12:00 AM – 12:00 PM UTC';
        ",
    );
}

/// Flexible periods follow English morning and noon at the displayed
/// precision. An undisplayed minute cannot split a noon interval.
#[test]
fn day_period_precision() {
    exercise(
        r"
        var f = Intl.DateTimeFormat('en', {dayPeriod:'long'});
        var g = Intl.DateTimeFormat('en', {
            hour:'numeric', minute:'numeric', dayPeriod:'narrow'
        });
        var noon = 43200000, later = noon + 61000;
        var shared = f.formatRangeToParts(noon, later);
        var distinct = g.formatRangeToParts(noon, later);
        f.format(0) === 'in the morning' && f.format(-1) === 'at night' &&
            f.format(later) === 'noon' && f.format(64800000) === 'in the evening' &&
            shared.length === 1 && shared[0].type === 'dayPeriod' &&
            shared[0].value === 'noon' && shared[0].source === 'shared' &&
            g.format(noon+59999) === '12:00 n' && g.format(later) === '12:01 in the afternoon' &&
            distinct[4].value === 'n' && distinct[4].source === 'startRange' &&
            distinct[distinct.length-1].source === 'endRange';
        ",
    );
}

/// Twenty-four-hour patterns omit the day period. Single minute and second
/// widths and the combined clock width agree with their resolved options.
#[test]
fn clock_components() {
    exercise(
        r"
        var f = Intl.DateTimeFormat('en', {hour:'numeric', dayPeriod:'long', hourCycle:'h24'});
        var short = Intl.DateTimeFormat('en', {minute:'2-digit'});
        var clock = Intl.DateTimeFormat('en', {minute:'numeric', second:'numeric'});
        var precise = Intl.DateTimeFormat('en', {second:'2-digit', fractionalSecondDigits:3});
        var t = 62004;
        f.format(t) === '24' && f.formatToParts(t).length === 1 &&
            f.resolvedOptions().dayPeriod === undefined &&
            short.format(t) === '1' && short.resolvedOptions().minute === 'numeric' &&
            clock.format(t) === '01:02' && clock.resolvedOptions().minute === '2-digit' &&
            precise.format(t) === '2.004' && precise.resolvedOptions().second === 'numeric';
        ",
    );
}

/// Zone and Link identifiers round-trip independently while labels and
/// historical offsets follow the primary identifier in each country.
#[test]
fn named_zone_identity() {
    exercise(
        r"
        function format(zone) {
            return Intl.DateTimeFormat('en', {
                timeZone:zone, timeZoneName:'long', hourCycle:'h23', hour:'numeric'
            });
        }
        var calcutta = format('ASIA/calcutta'), kolkata = format('Asia/Kolkata');
        var gmt = format('etc/GMT'), utc = format('UTC'), zero = format('-00');
        calcutta.resolvedOptions().timeZone === 'Asia/Calcutta' &&
            kolkata.resolvedOptions().timeZone === 'Asia/Kolkata' &&
            calcutta.format(0) === kolkata.format(0) &&
            calcutta.format(-3000000000000) === kolkata.format(-3000000000000) &&
            gmt.resolvedOptions().timeZone === 'Etc/GMT' &&
            gmt.format(0) === utc.format(0) && utc.format(0) === '00 Coordinated Universal Time' &&
            zero.resolvedOptions().timeZone === '+00:00' && zero.format(0) === '00 GMT';
        ",
    );
}

/// The selected numbering system controls the fractional decimal mark.
/// Clock separators and part boundaries stay independent of that mark.
#[test]
fn localized_fraction() {
    exercise(
        r"
        function check(system, expected, mark) {
            const date = Intl.DateTimeFormat('en', {
                timeZone: 'UTC', numberingSystem: system, hourCycle: 'h23',
                hour: '2-digit', minute: '2-digit', second: '2-digit', fractionalSecondDigits: 3
            });
            const parts = date.formatToParts(3723125);
            return date.format(3723125) === expected &&
                parts.map(p => p.value).join('') === expected &&
                parts[5].type === 'literal' && parts[5].value === mark &&
                parts[6].type === 'fractionalSecond';
        }
        check('arab', '٠١:٠٢:٠٣٫١٢٥', '٫') &&
            check('arabext', '۰۱:۰۲:۰۳٫۱۲۵', '٫') &&
            check('mathbold', '𝟎𝟏:𝟎𝟐:𝟎𝟑.𝟏𝟐𝟓', '.');
        ",
    );
}

/// Zone translations use the same transition history in every locale.
/// Missing short forms fall back to a location or a localized UTC offset.
#[test]
fn translated_zone_labels() {
    exercise(
        r"
        function formatter(locale, name) {
            return Intl.DateTimeFormat(locale, {timeZone:'Europe/Vienna',
                timeZoneName:name, hour:'numeric', minute:'numeric'});
        }
        const t = Date.UTC(2024,2,31,1);
        const de = formatter('de-AT', 'short');
        const zh = formatter('zh', 'long');
        const labels = zh.formatRangeToParts(t-1,t).filter(p=>p.type==='timeZoneName');
        de.format(t-1) === '01:59 MEZ' && de.format(t) === '03:00 MESZ' &&
            zh.format(t) === '中欧夏令时间 03:00' &&
            labels.length === 2 && labels[0].value === '中欧标准时间' &&
            labels[0].source === 'startRange' && labels[1].source === 'endRange' &&
            formatter('ja','shortGeneric').format(t) === '3:00 オーストリア時間' &&
            formatter('fr','short').format(t) === '03:00 UTC+2' &&
            Intl.DateTimeFormat('fr',{timeZone:'-03:00',timeZoneName:'longOffset'})
                .format(0).endsWith('UTC−03:00') &&
            Intl.DateTimeFormat('de',{timeZone:'UTC',timeZoneName:'shortOffset'})
                .format(0).endsWith('GMT+0');
        ",
    );
}
