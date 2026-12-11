//! Observable locale and digit-option reads through the public API.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ErrorKind, ExecutionError, Policy, Realm, Value, compile,
};

fn expect_true(source: &str) {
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

/// Constructors resolve canonical aliases and the longest available
/// regional prefix. Matching and filtering keep only relevant extensions.
#[test]
fn renderer_locales() {
    expect_true(
        r"
        var N = Intl.NumberFormat;
        var requested = ['qaa', 'deu-DE-u-nu-arab', 'en-IN', 'de-DE-u-nu-arab', 'ja'];
        var de = new N(requested, {numberingSystem:'LATN'});
        var supported = N.supportedLocalesOf(requested);
        var inr = new N('en-in-u-ca-gregory-nu-mathbold');
        var parts = inr.formatToParts(1234567n);
        var zh = new N('zh-Hant-TW', {notation:'compact'});
        var taiwan = new N('zh-tw', {notation:'compact'});
        var jp = new N('ja', {maximumFractionDigits: 0});
        var regional = new N('pt-PT-u-nu-deva', {numberingSystem:'latn'});
        var unsupported = new N('ko-u-nu-latn', {numberingSystem:'native'});
        supported.join(',') === 'de-DE-u-nu-arab,en-IN,ja' &&
            de.resolvedOptions().locale === 'de' && de.format(12345.75) === '12.345,75' &&
            (12345.75).toLocaleString('de-CH') === de.format(12345.75) &&
            inr.resolvedOptions().locale === 'en-IN-u-nu-mathbold' &&
            inr.format(1234567n) === '𝟏𝟐,𝟑𝟒,𝟓𝟔𝟕' &&
            parts[1].type === 'group' && parts[2].value === '𝟑𝟒' &&
            (1234567n).toLocaleString('en-IN') === '12,34,567' &&
            regional.resolvedOptions().locale === 'pt-PT' && regional.format(1234.5) === '1234,5' &&
            new N('pt-BR').format(1234.5) === '1.234,5' &&
            zh.resolvedOptions().locale === 'zh-Hant' && zh.format(100000000) === '1億' &&
            taiwan.resolvedOptions().locale === 'zh-TW' && taiwan.format(1000000000000) === '1兆' &&
            jp.formatRange(1, 2) === '1～2' && jp.formatRange(1, 1.1) === '約1' &&
            unsupported.resolvedOptions().locale === 'ko-u-nu-latn';
        ",
    );
}

/// Only a different, supported digit option supersedes the locale extension.
/// A malformed type aborts construction before reading later options.
#[test]
fn digit_overrides() {
    expect_true(
        r"
        const tag = 'en-u-nu-thai';
        for (const F of [Intl.NumberFormat, Intl.RelativeTimeFormat,
                         Intl.DurationFormat, Intl.DateTimeFormat]) {
            const make = value => new F(tag, {numberingSystem: value}).resolvedOptions();
            const same = make('ThAI');
            const unavailable = make('unknown-type');
            const changed = make('aRaB');
            if (same.locale !== tag || same.numberingSystem !== 'thai' ||
                unavailable.locale !== tag || unavailable.numberingSystem !== 'thai' ||
                changed.locale !== 'en' || changed.numberingSystem !== 'arab') throw F;
            let hint;
            try {
                new F(tag, {
                    numberingSystem: { [Symbol.toPrimitive](kind) { hint = kind; return 'thai-x'; } },
                    get style() { throw 1; },
                    get hour12() { throw 2; }
                });
                throw 3;
            } catch (e) {
                if (!(e instanceof RangeError) || hint !== 'string') throw e;
            }
        }
        true;
        ",
    );
}

/// Sharing regional pattern data must preserve each resolved locale name
/// across the four formatters that use number and list patterns.
#[test]
fn inherited_patterns() {
    expect_true(
        r"
        function check(tag, parent, amount, pair, days) {
            const n = new Intl.NumberFormat(tag, {notation:'compact'});
            const l = new Intl.ListFormat(tag);
            const t = new Intl.RelativeTimeFormat(tag);
            const d = new Intl.DurationFormat(tag);
            const value = {days:3, hours:2};
            return [n,l,t,d].every(f => f.resolvedOptions().locale === tag) &&
                n.format(1e12) === amount && l.format(['a','b']) === pair &&
                t.format(2,'days') === days &&
                d.format(value) === new Intl.DurationFormat(parent).format(value);
        }
        check('en-US', 'en', '1T', 'a and b', 'in 2 days') &&
            check('zh-TW', 'zh-Hant', '1兆', 'a和b', '2 天後');
        ",
    );
}

/// Compact coefficients, range endpoints and currency names use the
/// same cardinal forms, including distinct Polish teens and fractions.
#[test]
fn polish_forms() {
    expect_true(
        r"
        const N = Intl.NumberFormat;
        const amount = new N('pl-PL', {notation:'compact',compactDisplay:'long'});
        const months = new N('pl', {style:'unit',unit:'month',unitDisplay:'long'});
        const money = new N('pl', {
            style:'currency',currency:'USD',currencyDisplay:'name',minimumFractionDigits:0
        });
        const unit = months.formatRangeToParts(1,22n).find(p => p.type === 'unit');
        amount.resolvedOptions().locale === 'pl' &&
            amount.format(2000000n) === '2 miliony' &&
            amount.format(12000000) === '12 milionów' &&
            amount.format(22000000) === '22 miliony' &&
            months.formatRange(1,22n) === '1–22 miesiące' &&
            unit.source === 'shared' && unit.value === 'miesiące' &&
            money.format(2n) === '2 dolary amerykańskie' &&
            money.format(12) === '12 dolarów amerykańskich' &&
            money.format('2.5') === '2,5 dolara amerykańskiego' &&
            new Intl.DurationFormat('pl',{style:'long'}).format({months:12}) === '12 miesięcy' &&
            new Intl.ListFormat('pl').format(['A','B']) === 'A i B';
        ",
    );
}

/// An alias for Latin Serbian must select its own writing system. The
/// rounded fractional digits can select any of the three month forms.
#[test]
fn serbian_scripts() {
    expect_true(
        r"
        const options = {style:'unit',unit:'month',unitDisplay:'long'};
        const a = new Intl.NumberFormat('sh',options);
        const b = new Intl.NumberFormat('sr-RS',options);
        const requests = ['sh','sr-Latn','pl-PL','sr'];
        Intl.RelativeTimeFormat.supportedLocalesOf(requests).join() === 'sr-Latn,pl-PL,sr' &&
            a.resolvedOptions().locale === 'sr-Latn' && b.resolvedOptions().locale === 'sr' &&
            a.format('1.121') === '1,121 mesec' && a.format('1.124') === '1,124 meseca' &&
            a.format('1.114') === '1,114 meseci' && b.format('1.124') === '1,124 месеца' &&
            new Intl.DurationFormat('sh',{style:'long'}).format({months:2}) === '2 meseca' &&
            new Intl.ListFormat('sr').format(['A','B']) === 'A и B' &&
            new Intl.ListFormat('sh').format(['A','B']) === 'A i B';
        ",
    );
}

/// Combined precision picks between significant and fraction rounding
/// separately for each input. Spanish grouping starts later under auto.
#[test]
fn combined_precision() {
    expect_true(
        r"
        const N = Intl.NumberFormat;
        function fmt(roundingPriority, useGrouping) {
            return new N('es', {roundingPriority, useGrouping, roundingMode:'halfEven',
                maximumFractionDigits:1, maximumSignificantDigits:3});
        }
        const more = fmt('morePrecision','auto'), less = fmt('lessPrecision','always');
        const m = more.resolvedOptions(), l = less.resolvedOptions();
        m.roundingPriority === 'morePrecision' && m.useGrouping === 'auto' &&
            l.roundingPriority === 'lessPrecision' && l.useGrouping === 'always' &&
            more.format('0.25') === '0,25' && less.format('0.25') === '0,2' &&
            more.format('1234.55') === '1234,6' && less.format('1234.55') === '1.230' &&
            more.format(-1235n) === '-1235' && less.format(-1235n) === '-1.240';
        ",
    );
}

/// `SetNumberFormatDigitOptions` uses equal default fraction bounds for an
/// increment of two. Explicit incompatible bounds stop before `compactDisplay`.
#[test]
fn increment_validation_order() {
    expect_true(
        r"
        const N = Intl.NumberFormat;
        function rejects(roundingPriority, expected) {
            let log = '';
            const opts = {
                minimumFractionDigits:1, maximumFractionDigits:2,
                get roundingIncrement() { log += 'i'; return 2; },
                roundingPriority,
                get trailingZeroDisplay() { log += 'z'; return 'auto'; },
                get compactDisplay() { log += 'c'; throw 42; }
            };
            try { new N('en', opts); return false; }
            catch (error) { return error instanceof expected && log === 'iz'; }
        }
        const p = new N('en', {style:'percent', roundingIncrement:2});
        const u = new N('en', {style:'unit', unit:'meter', roundingIncrement:2});
        const unit = u.resolvedOptions();
        rejects('auto', RangeError) && rejects('morePrecision', TypeError) &&
            p.resolvedOptions().style === 'percent' && p.format('0.03') === '4%' &&
            unit.style === 'unit' && unit.minimumFractionDigits === 0 &&
            unit.maximumFractionDigits === 0 && u.format('3') === '4 m';
        ",
    );
}

/// An increment greater than one changes the maximum fraction default to
/// the minimum. Decimal and currency styles have different minima.
#[test]
fn default_increment_scale() {
    expect_true(
        r"
        const N = Intl.NumberFormat;
        const decimal = new N('en', {style:'decimal', roundingIncrement:2});
        const explicit = new N('en', {maximumFractionDigits:0, roundingIncrement:2});
        const currency = new N('en', {style:'currency', currency:'USD', roundingIncrement:2});
        const d = decimal.resolvedOptions(), c = currency.resolvedOptions();
        d.minimumFractionDigits === 0 && d.maximumFractionDigits === 0 &&
            decimal.format('3') === '4' && explicit.format('3') === '4' &&
            c.minimumFractionDigits === 2 && c.maximumFractionDigits === 2 &&
            currency.format('3.01') === '$3.02' && currency.format('-3.01') === '-$3.02';
        ",
    );
}

/// South Sudan inherits Arabic text but selects different digits and
/// currency symbols. A supported number-system option overrides the tag.
#[test]
fn arabic_regions() {
    expect_true(
        r"
        const N = Intl.NumberFormat;
        const gbp = {style:'currency', currency:'GBP'};
        const base = new N('ar',gbp), south = new N('ar-SS',gbp);
        const signed = new N('ar-SS-u-nu-latn',{style:'percent',signDisplay:'always'});
        const other = new N('ar-SS-u-nu-latn',{numberingSystem:'arabext'});
        N.supportedLocalesOf(['ar','ar-SS']).join() === 'ar,ar-SS' &&
            base.resolvedOptions().numberingSystem === 'latn' &&
            south.resolvedOptions().locale === 'ar-SS' &&
            south.resolvedOptions().numberingSystem === 'arab' &&
            base.format(-1) === '\u200f\u200e-1.00\u00a0UK£' &&
            south.format(-1) === '\u061c-\u200f١٫٠٠\u00a0GB£' &&
            south.formatRange(1,2) === '\u200f١٫٠٠–٢٫٠٠\u00a0GB£' &&
            signed.resolvedOptions().locale === 'ar-SS-u-nu-latn' &&
            signed.format('0.245') === '\u200e+25\u200e%\u200e' &&
            new N('ar-SS',{numberingSystem:'latn'}).formatRange(1,2) === '1–2' &&
            other.resolvedOptions().locale === 'ar-SS' &&
            other.format(-1234n) === '\u200e-\u200e۱٬۲۳۴' &&
            new N('ar-SS',{notation:'scientific'}).format(0.01) === '١أس\u061c-٢';
        ",
    );
}

/// Explicit and implicit signs can straddle different direction marks.
/// Consecutive marks occupy a single literal part, including parentheses.
#[test]
fn arabic_affixes() {
    expect_true(
        r"
        const N = Intl.NumberFormat;
        const eur = new N('ar', {style:'currency', currency:'EUR',
                                  signDisplay:'always', currencySign:'accounting'});
        const usd = new N('ar', {style:'currency', currency:'USD', notation:'compact'});
        const parts = eur.formatToParts(-0);
        const small = usd.formatToParts(-2), big = usd.formatToParts(-4000);
        parts.map(p => p.type).join() === 'literal,integer,decimal,fraction,currency,literal' &&
            parts[0].value === '(\u061c' && parts[5].value === ')' &&
            eur.format(1) === '\u200e+\u061c1.00€' &&
            small[0].value === '\u200f\u200e' && small[1].type === 'minusSign' &&
            big[0].value === '\u200e' && big[1].type === 'minusSign' &&
            big[2].value === '\u200f' && big[3].value === '4' &&
            usd.format(-4000) === '\u200e-\u200f4\u00a0آلاف\u00a0US$';
        ",
    );
}

/// ECMA-402 requires a numeral in a `NumberFormat` pattern.
/// A relative-time phrase can express the rounded count in words alone.
#[test]
fn arabic_counts() {
    expect_true(
        r"
        const r = new Intl.RelativeTimeFormat('ar-SS');
        const two = r.formatToParts(2,'year'), few = r.formatToParts(3,'year');
        const duration = new Intl.DurationFormat('ar-SS',{style:'long'});
        const hour = new Intl.NumberFormat('ar-SS',{style:'unit',unit:'hour',unitDisplay:'long'});
        r.resolvedOptions().numberingSystem === 'arab' &&
            two.length === 1 && two[0].type === 'literal' && two[0].unit === undefined &&
            two[0].value === 'خلال سنتين' &&
            few[1].unit === 'year' && few[1].type === 'integer' && few[1].value === '٣' &&
            hour.format(1) === '١ ساعة' && hour.format(2) === '٢ ساعتان' &&
            duration.format({ hours: 3 }) === '٣ ساعات' &&
            new Intl.DurationFormat('ar-SS').resolvedOptions().numberingSystem === 'arab' &&
            new Intl.ListFormat('ar').format(['A','B']) === 'A وB';
        ",
    );
}

/// Turkish percent patterns put the sign before the symbol and digits.
/// Only numbering systems with an independent pattern override that order.
#[test]
fn turkish_percent() {
    expect_true(
        r"
        const N = Intl.NumberFormat;
        const f = new N('tr-TR', {style:'percent'});
        const parts = f.formatToParts(-12.5);
        const signed = new N('tr', {style:'percent', signDisplay:'always'});
        const arab = new N('tr-u-nu-arab', {style:'percent'});
        const compact = new N('tr', {style:'percent', notation:'compact'});
        N.supportedLocalesOf('tr-TR').join() === 'tr-TR' &&
            f.resolvedOptions().locale === 'tr' && f.format(-0) === '-%0' &&
            parts.map(p => p.type).join() === 'minusSign,percentSign,integer,group,integer' &&
            parts.map(p => p.value).join('') === '-%1.250' &&
            signed.format('12.345') === '+%1.235' && compact.format(11n) === '%1,1\u00a0B' &&
            f.formatRange(1, 2) === '%100 – %200' &&
            arab.format(-1) === '\u061c-١٠٠٪\u061c' &&
            new Intl.RelativeTimeFormat('tr').format(2,'day') === '2 gün sonra' &&
            new Intl.DurationFormat('tr',{style:'long'}).format({ hours: 2 }) === '2 saat' &&
            new Intl.ListFormat('tr').format(['A','B']) === 'A ve B';
        ",
    );
}

/// Regional matching and numbering-system overrides agree across the
/// numeric renderers. Plural selection uses its own locale and option set.
#[test]
fn regional_numbering_options() {
    expect_true(
        r"
        const tags = ['qaa', 'ar-SS-u-nu-latn', 'tr'];
        let reads = '';
        const options = {
            get localeMatcher() { reads += 'L'; return 'lookup' },
            get numberingSystem() { reads += 'N'; return 'arab' }
        };
        const nf = new Intl.NumberFormat(tags, options);
        const rt = new Intl.RelativeTimeFormat(tags, options);
        const df = new Intl.DurationFormat(tags, options);
        const pr = new Intl.PluralRules(tags, options);
        reads === 'LNLNLNL' &&
            [nf, rt, df].every(f => {
                const r = f.resolvedOptions();
                return r.locale === 'ar-SS' && r.numberingSystem === 'arab';
            }) &&
            nf.format(123n) === '١٢٣' &&
            (123n).toLocaleString('ar-SS') === nf.format(123n) &&
            (123).toLocaleString('ar-SS-u-nu-latn') === '123' &&
            pr.resolvedOptions().locale === 'ar' && pr.select(2) === 'two';
        ",
    );
}

/// Deferred precision values retain their original types and binary64
/// fractions. Inactive bounds cannot trigger conversion or errors.
#[test]
fn delayed_values() {
    expect_true(
        r"
        var N = Intl.NumberFormat;
        var inactive = new N('ja', {minimumFractionDigits: Symbol(), maximumFractionDigits: 12n,
            minimumSignificantDigits: true, maximumSignificantDigits: '2'});
        var reads = '', options = {minimumFractionDigits: null, maximumFractionDigits: 2.999,
            get roundingMode() { reads += 'r'; this.maximumFractionDigits = 4; return 'floor'; }};
        var active = new N('de', options);
        function rejects(value, error) {
            try { new N('de', {maximumFractionDigits: value}); } catch(e) {return e instanceof error;}
            return false;
        }
        inactive.resolvedOptions().maximumSignificantDigits === 2 &&
            reads === 'r' && active.resolvedOptions().maximumFractionDigits === 2 &&
            active.format(1.239) === '1,23' &&
            new N('de', {maximumFractionDigits: -0}).resolvedOptions().maximumFractionDigits === 0 &&
            rejects(100.00000000000001, RangeError) && rejects(-0.000001, RangeError) &&
            rejects(NaN, RangeError) && rejects(Infinity, RangeError) &&
            rejects(Symbol(), TypeError) && rejects(2n, TypeError);
        ",
    );
}

/// Reads, active conversions and error checks must interleave exactly as
/// specified. Inactive fraction limits are still read without coercion.
#[test]
fn option_order() {
    expect_true(
        r"
        var log = '';
        var opts = {};
        function watch(key, marker, value) {
            Object.defineProperty(opts, key, {get: function() {
                log += marker;
                return value;
            }});
        }
        function count(marker, n) {
            return {valueOf: function() {
                log += marker;
                return n;
            }};
        }
        watch('localeMatcher', 'a', 'lookup');
        watch('numberingSystem', 'b', 'latn');
        watch('style', 'c', {toString: function() {log += 'C';return 'decimal';}});
        watch('currency', 'd', 'EUR');
        watch('currencyDisplay', 'e', 'name');
        watch('currencySign', 'f', 'accounting');
        watch('unit', 'g', 'liter');
        watch('unitDisplay', 'h', 'long');
        watch('notation', 'i', 'standard');
        watch('minimumIntegerDigits', 'j', count('J', 1));
        watch('minimumFractionDigits', 'k', count('K', 500));
        watch('maximumFractionDigits', 'l', count('L', 300));
        watch('minimumSignificantDigits', 'm', count('M', 2));
        watch('maximumSignificantDigits', 'n', count('N', 4));
        watch('roundingIncrement', 'o', count('O', 1));
        watch('roundingMode', 'p', 'ceil');
        watch('roundingPriority', 'q', 'auto');
        watch('trailingZeroDisplay', 'r', 'auto');
        watch('compactDisplay', 's', 'long');
        watch('useGrouping', 't', {toString: function() { log += 'T'; return 'min2'; }});
        watch('signDisplay', 'u', 'always');
        var fmt = Intl.NumberFormat('en', opts);
        log === 'abcCdefghijJklmnoOpqrMNstTu' && fmt.format(1234.1) === '+1235' &&
            fmt.resolvedOptions().minimumFractionDigits === undefined;
    ",
    );
}

/// A locale getter can mutate the list. A later option getter can change
/// properties without replacing previously captured precision values.
#[test]
fn mutation() {
    expect_true(
        r"
        var log = '';
        var locales = {length: {valueOf: function() {log += 'a'; return 3;}}};
        Object.defineProperty(locales, '0', {get: function () {
            log += 'b';
            locales[1] = {toString: function() {log += 'c';return 'eng-gb-u-nu-mathbold';}};
            return 'fr';
        }});
        var opts = {minimumFractionDigits: {valueOf: function(){log += 'f';return 2;}}};
        Object.defineProperty(opts, 'roundingMode', {get: function () {
            log += 'd';
            opts.minimumFractionDigits = 8;
            return {toString: function () { log += 'e'; return 'halfEven'; }};
        }});
        var fmt = new Intl.NumberFormat(locales, opts);
        var resolved = fmt.resolvedOptions();
        log === 'abcdef' && resolved.locale === 'en-u-nu-mathbold' &&
            resolved.minimumFractionDigits === 2 && fmt.format(2) === '𝟐.𝟎𝟎';
    ",
    );
}

/// Intercepted locale presence and value reads occur once in order.
/// The first matching locale does not suppress later observable reads.
#[test]
fn intercepted_lists_and_options() {
    expect_true(
        r"
        var events = '';
        var locales = new Proxy({length: 3}, {
            has(target, key) {
                events += 'h' + key;
                if (key === '1') return false;
                target[key] = key === '0' ? 'en-u-nu-mathbold' : 'fr';
                return 42;
            },
            get(target, key, receiver) {
                if (receiver !== locales || key === '1') throw 1;
                events += 'g' + key;
                return target[key];
            }
        });
        var options = Object.create(new Proxy({}, {
            has() { throw 2; },
            get(target, key, receiver) {
                if (receiver !== options) throw 3;
                if (key === 'localeMatcher') events += 'm';
                if (key === 'style') { events += 's'; return 'decimal'; }
                if (key === 'minimumFractionDigits') {
                    events += 'd';
                    return {valueOf() { events += 'v'; return 2; }};
                }
                if (key === 'roundingMode') { events += 'r'; return 'floor'; }
            }
        }));
        Reflect.get = function() { throw 4; };
        Reflect.has = function() { throw 5; };
        var fmt = Intl.NumberFormat(locales, options);
        events === 'glengthh0g0h1h2g2msdrv' && fmt.format(2) === '𝟐.𝟎𝟎';
    ",
    );
}

/// A failed presence trap, invalid locale or revoked option proxy
/// stops before the next read and preserves the original thrown value.
#[test]
fn intercepted_errors() {
    expect_true(
        r"
        var sentinel = {}, events = '';
        var locales = new Proxy(['en', 'bad_tag'], {
            has(target, key) {
                events += 'h' + key;
                if (key === '1') throw sentinel;
                return true;
            }
        });
        var options = new Proxy({}, {get() { throw 1; }});
        function check() {
            try { Intl.NumberFormat(locales, options); return false; }
            catch (e) { if (e !== sentinel || events !== 'h0h1') return false; }
            try { Intl.NumberFormat(new Proxy(['en', 'bad_tag'], {}), options); return false; }
            catch (e) { if (!(e instanceof RangeError)) return false; }
            var p = Proxy.revocable({}, {get(target, key) {
                events += key; p.revoke();
            }});
            events = '';
            try { Intl.NumberFormat('en', p.proxy); return false; }
            catch (e) { return e instanceof TypeError && events === 'localeMatcher'; }
        }
        check();
    ",
    );
}

/// A primitive option receiver is boxed only for observable getters.
/// Mutations of the first getter's receiver reach subsequent getters.
#[test]
fn inherited_options() {
    expect_true(
        r"
        var saved;
        Object.defineProperty(Number.prototype, 'localeMatcher', {get: function() {
            saved = this;
            this.style = 'percent';
            return 'best fit';
        }});
        Object.defineProperty(Number.prototype, 'signDisplay', {get: function() {
            if (this !== saved) throw 1;
            return 'always';
        }});
        var fmt = Intl.NumberFormat('en', 42);
        saved.valueOf() === 42 && fmt.format(0.5) === '+50%';
    ",
    );
}

/// The intrinsic locale formatter reads the original Number slot and
/// observes locale and digit hooks even after replacement of Intl methods.
#[test]
fn locale_string() {
    expect_true(
        r"
        var log = '';
        var boxed = new Number(-12.5);
        boxed.valueOf = function() { throw true; };
        var locales = [{toString: function() {log += 'a'; return 'en-u-nu-mathbold';}}];
        var opts = {minimumFractionDigits: {valueOf: function() {log += 'c'; return 3;}}};
        Object.defineProperty(opts, 'trailingZeroDisplay', {get: function() {
            log += 'b';
            opts.minimumFractionDigits = 1;
            return 'auto';
        }});
        Intl.NumberFormat = function() { throw true; };
        boxed.toLocaleString(locales, opts) === '-𝟏𝟐.𝟓𝟎𝟎' && log === 'abc' &&
            Number.prototype.toLocaleString.call(-0) === '-0';
    ",
    );
}

/// A boxed integer keeps its exact value across option hooks.
/// Prototype inheritance alone does not confer the `BigInt` brand.
#[test]
fn integer_locale_string() {
    expect_true(
        r"
        var boxed = Object(9007199254740993n), log = '';
        var locales = [{toString: function() {log += 'a'; return 'en';}}];
        var opts = {get useGrouping(){log += 'b'; return false;}};
        boxed.valueOf = function() {throw 1;};
        BigInt.prototype.toString = function() {throw 2;};
        Intl.NumberFormat = function() {throw 3;};
        var fake = Object.create(boxed), kind;
        try {fake.toLocaleString(locales, opts);} catch (err) {kind = err;}
        kind instanceof TypeError && log === '' &&
            boxed.toLocaleString(locales, opts) === '9007199254740993' &&
            log === 'ab' && (-12345n).toLocaleString() === '-12,345';
    ",
    );
}

/// An exact integer multiple of the rounding increment keeps every
/// digit even beyond 34 decimal places after scaling by a hundred.
#[test]
fn integer_percent_grid() {
    expect_true(
        r"
        var digits = '6'.repeat(34);
        var value = BigInt(digits);
        var opts = {
            style: 'percent', minimumFractionDigits: 4, maximumFractionDigits: 4,
            roundingIncrement: 5000, roundingMode: 'halfTrunc', useGrouping: false
        };
        var fmt = Intl.NumberFormat('en', opts), show = fmt.format;
        var expected = digits + '00.0000%';
        show(value) === expected && value.toLocaleString('en', opts) === expected &&
            show(-value) === '-' + expected && show({valueOf(){return value;}}) === expected;
    ",
    );
}

/// ECMA-402 `ToIntlMathematicalValue` maps underflow to signed zero.
/// `ComputeExponent` rounds a positive magnitude. The final rounding
/// uses the original signed decimal scaled by the chosen power of ten.
#[test]
fn notation_rounds_original_signed_input() {
    expect_true(
        r"
        function grid(notation, roundingMode, roundingIncrement) {
            const fmt = Intl.NumberFormat('en', {
                notation, roundingMode, roundingIncrement,
                minimumFractionDigits: 0, maximumFractionDigits: 0
            });
            return (value, expected) => fmt.format(value) === expected &&
                fmt.formatToParts(value).map(p => p.value).join('') === expected;
        }
        const floor = grid('standard', 'floor', 1);
        const ceil = grid('scientific', 'ceil', 1);
        const pairs = grid('engineering', 'halfExpand', 2);
        floor('-2.47e-324', '-0') && floor('-2.48e-324', '-1') &&
            ceil('-9.99', '-0E1') && ceil('9.99', '1E1') &&
            pairs('999.99', '0E3') && pairs('1000', '2E3');
    ",
    );
}

/// Nested formatting callbacks must preserve exact integers and consume
/// only the explicitly metered guest continuations as depth grows.
#[test]
fn nested_integer_arguments() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = r"
                let fmt = Intl.NumberFormat('en', {
                    useGrouping:false, minimumFractionDigits:1,
                    maximumFractionDigits:1, roundingIncrement:2
                });
                let f = fmt.format, left = 120;
                let x = {valueOf() {return --left ? f(x) : 10n ** 33n + 1n;}};
                try { f(x) === '1' + '0'.repeat(32) + '1.0' } catch (e) { false }
            ";
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            let mut policy = Policy::permissive();
            policy.set(
                jillclimb_interpreter::Resource::Frames,
                jillclimb_interpreter::Limit::Finite(240),
            );
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(
                    jillclimb_interpreter::Fault::Exhausted(
                        jillclimb_interpreter::Resource::Frames
                    )
                ))
            ));
            policy.set(
                jillclimb_interpreter::Resource::Frames,
                jillclimb_interpreter::Limit::Finite(241),
            );
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Integers preserve magnitudes beyond Number overflow. Text and parts
/// handle mixed ranges, formatting aliases and supplementary digits.
#[test]
fn integer_ranges() {
    expect_true(
        r"
        var digits = '9'.repeat(513), value = BigInt(digits);
        var fmt = Intl.NumberFormat('en', {useGrouping: false}), log = '';
        var start = {valueOf(){log += 'a'; return value;}};
        var end = {valueOf(){log += 'b'; return 3.125;}};
        var parts = fmt.formatRangeToParts(start, end);
        var bold = Intl.NumberFormat('en-u-nu-mathbold', {useGrouping: false});
        log === 'ab' && parts[0].value === digits && parts[0].source === 'startRange' &&
            parts[1].source === 'shared' && parts[4].source === 'endRange' &&
            parts[4].value === '125' && fmt.format(digits) === '∞' &&
            fmt.format(value) === digits && bold.formatToParts(value)[0].value === '𝟗'.repeat(513) &&
            fmt.formatRange('9007199254740993', 9007199254740993n) === '~9007199254740993';
    ",
    );
}

/// Unknown currency names retain their canonical code. A narrow symbol
/// applies to exact scaled integers and special values as well.
#[test]
fn currency_fallback() {
    expect_true(
        r"
        const N = Intl.NumberFormat;
        const code = new N('en',{style:'currency',currency:'zzz',currencyDisplay:'name'});
        const narrow = new N('en',{style:'currency',currency:'CAD',
            currencyDisplay:'narrowSymbol',notation:'compact'});
        const parts = narrow.formatToParts(2300000n);
        code.resolvedOptions().currency === 'ZZZ' && code.format('2.5') === '2.50 ZZZ' &&
            parts[0].type === 'currency' && parts[0].value === '$' &&
            parts.map(p => p.value).join('') === '$2.3M' &&
            narrow.format(Infinity) === '$∞' && narrow.format(NaN) === '$NaN';
        ",
    );
}

/// Identical infinite endpoints share one approximation while signed
/// infinities remain distinct. Nonfinite unit counts select the other form.
#[test]
fn infinite_ranges() {
    expect_true(
        r"
        const N = Intl.NumberFormat;
        const n = new N('en-u-nu-arab',{notation:'compact'});
        const equal = n.formatRangeToParts(Infinity, Infinity);
        const signed = n.formatRangeToParts(-Infinity, Infinity);
        const mixed = n.formatRangeToParts(Infinity, 8n);
        const meters = new N('en',{style:'unit',unit:'meter',unitDisplay:'long'});
        equal.map(p => p.type).join() === 'approximatelySign,infinity' &&
            equal.map(p => p.value).join('') === '~∞' && equal.every(p => p.source === 'shared') &&
            signed.filter(p => p.type === 'infinity').map(p => p.source).join() === 'startRange,endRange' &&
            mixed.filter(p => p.source === 'startRange').map(p => p.type).join() === 'infinity' &&
            mixed.filter(p => p.source === 'endRange').map(p => p.value).join('') === '٨' &&
            mixed.map(p => p.value).join('') === n.formatRange(Infinity, 8n) &&
            meters.format(-Infinity) === '-∞ meters' && meters.format(NaN) === 'NaN meters';
        ",
    );
}

/// Negative sign display uses the rounded value. The selected Arabic digit
/// system also determines the directional marks on signs and exponents.
#[test]
fn localized_signs_after_rounding() {
    expect_true(
        r"
        const N = Intl.NumberFormat;
        const p = new N('en-u-nu-arabext', {style:'percent', signDisplay:'negative'});
        const e = new N('en-u-nu-arab', {notation:'scientific'});
        const exponent = e.formatToParts('0.01');
        p.format('-0.0049') === '۰٪' && p.format(-0) === '۰٪' &&
            p.format('-0.005') === '\u200e-\u200e۱٪' && p.format(-1n) === '\u200e-\u200e۱۰۰٪' &&
            exponent.map(p => p.type).join() === 'integer,exponentSeparator,literal,exponentMinusSign,exponentInteger' &&
            exponent.map(p => p.value).join('') === '١اس\u061c-٢' &&
            e.format('0.01') === '١اس\u061c-٢';
        ",
    );
}

/// A shared currency affix includes its sign and spacing. Parts and text
/// must agree and distinguish mixed signs, even with accounting parentheses.
#[test]
fn currency_ranges() {
    expect_true(
        r"
        function inspect(locale, currency, signDisplay, currencySign, a, b, expected, sources) {
            var n = new Intl.NumberFormat(locale, {
                style:'currency', currency, signDisplay, currencySign, maximumFractionDigits:0
            });
            var text = '', fields = '';
            for (var p of n.formatRangeToParts(a,b)) {
                text += p.value;
                fields += p.source === 'shared' ? '=' : p.source === 'startRange' ? '<' :
                    p.source === 'endRange' ? '>' : '?';
            }
            return text === expected && text === n.formatRange(a,b) && fields === sources;
        }
        inspect('en','USD','auto','standard',2n,7,'$2 – $7','<<=>>') &&
        inspect('en','USD','always','standard',2n,7,'+$2–7','==<=>') &&
        inspect('pt-PT','EUR','always','standard',2,7n,'+2 - 7\u00a0€','=<=>==') &&
        inspect('en','USD','auto','accounting',-2,-7n,'($2–7)','==<=>=') &&
        inspect('en','USD','auto','accounting',-2,7n,'($2) – $7','<<<<=>>') &&
        inspect('en','USD','auto','standard',2.1,'2','~$2','===');
        ",
    );
}

/// Compact width and accounting signs compose independently. Each
/// scaled endpoint keeps its own sign, scale and enclosing parentheses.
#[test]
fn scaled_currency_ranges() {
    expect_true(
        r"
        const options = {style:'currency',currency:'USD',currencySign:'accounting',
            notation:'compact',compactDisplay:'long'};
        const usd = new Intl.NumberFormat('en', options);
        const brackets = usd.formatRangeToParts(-3000n,-5000000)
            .filter(p => p.value === '(' || p.value === ')');
        options.signDisplay = 'never';
        const unsigned = new Intl.NumberFormat('en', options);
        options.currencyDisplay = 'code';
        options.signDisplay = 'auto';
        const code = new Intl.NumberFormat('de', options);
        usd.format(-0) === '($0)' && usd.format('-12345') === '($12 thousand)' &&
            usd.formatRange(-3000n,-5000000) === '($3 thousand) – ($5 million)' &&
            brackets.map(p => p.source).join() === 'startRange,startRange,endRange,endRange' &&
            unsigned.format(-3000) === '$3 thousand' && code.format(2000) === '2 Tausend\u00a0USD';
        ",
    );
}

/// Sharing a separated percent suffix never loses the sign of an endpoint.
/// Equal rounded displays still return one approximation.
#[test]
fn signed_percent_ranges() {
    expect_true(
        r"
        for (const notation of ['compact','standard']) {
            const n = new Intl.NumberFormat('de', {style:'percent',notation});
            const negative = n.formatRangeToParts(-0.09,-0.04);
            const sources = type => negative.filter(p => p.type === type).map(p => p.source).join();
            if (sources('minusSign') !== 'startRange,endRange' || sources('percentSign') !== 'shared' ||
                negative.map(p => p.value).join('') !== '-9 – -4\u00a0%' ||
                n.formatRange(-0.09,0.04) !== '-9–4\u00a0%' ||
                n.formatRange(0.09,-0.04) !== '9 – -4\u00a0%' ||
                n.formatRange(-0,0) === n.formatRange(0,-0) ||
                n.formatRangeToParts(-0.09,-0.09)[0].type !== 'approximatelySign') throw 1;
        }
        true
        ",
    );
}

/// Scaling precedes rounding. A carry preserves two compact percent
/// digits unless an explicit digit or trailing-zero option takes precedence.
#[test]
fn percent_scale_carries() {
    expect_true(
        r"
        const n = new Intl.NumberFormat('en',{notation:'compact',style:'percent'});
        const fixed = new Intl.NumberFormat('en',{
            notation:'compact',style:'percent',minimumFractionDigits:1,maximumFractionDigits:1
        });
        const strip = new Intl.NumberFormat('en',{
            notation:'compact',style:'percent',trailingZeroDisplay:'stripIfInteger'
        });
        n.format('9.99499999999999999999999') === '999%' &&
            n.format('9.99500000000000000000001') === '1.0K%' &&
            strip.format('9.995') === '1K%' &&
            n.format(10) === '1K%' &&
            n.format('-9999.9999999999999999999') === '-1.0M%' &&
            fixed.format(10) === '1.0K%';
        ",
    );
}

/// Measurement names follow the locale's plural range rule. Compact
/// scales stay with both endpoints so their magnitudes remain distinct.
#[test]
fn named_ranges() {
    expect_true(
        r"
        var mph = new Intl.NumberFormat('ja',{style:'unit',unit:'mile-per-hour',unitDisplay:'long'});
        var length = new Intl.NumberFormat('en',{style:'unit',unit:'meter',unitDisplay:'long'});
        var money = new Intl.NumberFormat('en',{style:'currency',currency:'USD',
            currencyDisplay:'name', maximumFractionDigits:0});
        var compact = new Intl.NumberFormat('en',{style:'currency',currency:'USD',
            notation:'compact',maximumFractionDigits:0});
        var parts = length.formatRangeToParts(2n,1);
        length.formatRange(2n,1) === '2–1 meters' && parts[4].source === 'shared' &&
            parts[4].type === 'unit' && parts[4].value === 'meters' &&
            money.formatRange(2n,1) === '2–1 US dollars' &&
            mph.formatRange(2,4) === '時速 2～4 マイル' &&
            mph.formatRange(2,2n) === '時速 約2 マイル' &&
            compact.formatRange(1000000,2000000) === '$1M – $2M' &&
            compact.formatRange(1,2000000) === '$1 – $2M';
        ",
    );
}

/// A directional mark can make a bare sign longer than one code point.
/// Sharing that sign would equate two ranges with opposite end signs.
#[test]
fn range_polarity() {
    expect_true(
        r"
        var fmt = new Intl.NumberFormat('pt-PT-u-nu-arab');
        fmt.formatRange(-2,-5) === fmt.format(-2)+' - '+fmt.format(-5) &&
            fmt.formatRange(-2,5) === fmt.format(-2)+' - '+fmt.format(5) &&
            fmt.formatRange(-2,-5) !== fmt.formatRange(-2,5);
        ",
    );
}

/// Receiver validation takes precedence over locale access. For a valid
/// receiver, even NaN, locale and option exceptions remain observable.
#[test]
fn locale_receiver() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let evaluate = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    evaluate(
        r"
        var meth = Number.prototype.toLocaleString;
        var hook = {toString: function() {throw false;}};
        var fake = Object.create(Number.prototype);
    ",
    )
    .unwrap();
    let Err(ExecutionError::Exception(reason)) = evaluate("meth.call(fake, [hook])") else {
        panic!()
    };
    assert_eq!(realm.error_kind(reason).unwrap(), Some(ErrorKind::Type));
    for source in [
        "meth.call(0, [hook])",
        "meth.call(NaN, 'en', {style: hook})",
    ] {
        assert!(matches!(
            evaluate(source),
            Err(ExecutionError::Exception(Value::Boolean(false)))
        ));
    }
}

/// Range identity depends on the visible precision and sign. Equal
/// displays share all parts, even across different numeric types.
#[test]
fn range_identity() {
    expect_true(
        r"
        var fmt = Intl.NumberFormat('en', {signDisplay:'never', maximumSignificantDigits:21});
        var a = '12.1234567890123456789', b = '12.1234567890123456788';
        var zeros = fmt.formatRangeToParts(-0, 0n);
        zeros.length === 2 && zeros[0].type === 'approximatelySign' &&
            zeros[0].source === 'shared' && zeros[1].type === 'integer' &&
            zeros[1].value === '0' && zeros[1].source === 'shared' &&
            fmt.formatRange(-Infinity, Infinity) === '~∞' &&
            Number(a) === Number(b) && fmt.formatRange(a, b) === a + '–' + b;
        ",
    );
}

/// Exponents with two supplementary digits retain both UTF-16 pairs.
#[test]
fn scientific_supplementary_digits() {
    expect_true(
        r"
        var fmt = Intl.NumberFormat('en-u-nu-mathbold', {notation:'scientific'});
        var parts = fmt.formatToParts(1e-10);
        parts[3].type === 'exponentInteger' && parts[3].value === '𝟏𝟎' &&
            fmt.formatRange(1e-10, '0.0000000001') === '~𝟏E-𝟏𝟎';
        ",
    );
}

/// A coercion result of undefined is a supplied value. Throws survive
/// unchanged, and a foreign exception cannot mask a prior range error.
#[test]
fn option_errors() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let evaluate = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    evaluate("var empty = {valueOf: function(){}, toString: function(){}};").unwrap();
    for key in [
        "localeMatcher",
        "style",
        "minimumIntegerDigits",
        "maximumFractionDigits",
        "useGrouping",
    ] {
        let source = format!("Intl.NumberFormat('en', {{ {key}: empty }})");
        let Err(ExecutionError::Exception(reason)) = evaluate(&source) else {
            panic!("{key}")
        };
        assert_eq!(realm.error_kind(reason).unwrap(), Some(ErrorKind::Range));
    }
    evaluate(
        r"
        var opts = {};
        Object.defineProperty(opts, 'style', {get: function() {throw true;}});
    ",
    )
    .unwrap();
    let Err(ExecutionError::Exception(reason)) =
        evaluate("Intl.NumberFormat(['en', 'bad_tag'], opts)")
    else {
        panic!()
    };
    assert_eq!(realm.error_kind(reason).unwrap(), Some(ErrorKind::Range));
    assert!(matches!(
        evaluate("Intl.NumberFormat(['en'], opts)"),
        Err(ExecutionError::Exception(Value::Boolean(true)))
    ));
}

/// Floor can carry a negative compact coefficient across a plural pattern
/// boundary. Equal displays still form a single approximate range.
#[test]
fn compact_signed_carry() {
    expect_true(
        r"
        const f = new Intl.NumberFormat('es', {
            notation: 'compact', compactDisplay: 'long',
            roundingMode: 'floor', maximumFractionDigits: 0
        });
        function pair(a, b, expected) {
            const parts = f.formatRangeToParts(a, b);
            return f.format(a) === expected && f.format(b) === expected &&
                parts[0].type === 'approximatelySign' &&
                parts.every(p => p.source === 'shared') &&
                f.formatRange(a, b) === parts[0].value + expected;
        }
        pair(-9600000, -10000000, '-10 millones') &&
            pair(-9600000n, -10000000, '-10 millones') &&
            pair(-9600000000000, -10000000000000n, '-10 billones') &&
            pair(-9600000000000n, -10000000000000n, '-10 billones');
    ",
    );
}
