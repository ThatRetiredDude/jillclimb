//! Collation through the public compiler, evaluator and snapshot APIs.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::thread;

use jillclimb_host::{Local, run};
use jillclimb_interpreter::{
    CompileOptions, ErrorKind, ExecutionError, Fault, Limit, Policy, Realm, Resource, Value,
    compile, export_cache, import_cache,
};
use jillclimb_snapshot_examples::{Encoding, Output};

/// Discard the source and compare in two isolated realms. Replacing the
/// constructor property cannot change the intrinsic used by localeCompare.
#[test]
fn isolated_comparators() {
    let source = String::from(
        r"
        const a = Intl.Collator(['qfz', 'EN-us-u-kn-kf-upper'], { numeric: true });
        const b = new Intl.Collator('en-u-kn-kf-upper', {
            numeric: false, caseFirst: 'lower', ignorePunctuation: true
        });
        const cmp = a.compare;
        const opts = b.resolvedOptions();
        Intl.Collator = null;
        cmp === a.compare && cmp !== b.compare && cmp.name === '' && cmp.length === 2 &&
            cmp('A','a') < 0 && cmp('𝟐','0002') === 0 && cmp('2','10') < 0 &&
            cmp.call(null, 'e\u0301', 'é') === 0 && cmp() === 0 &&
            a.resolvedOptions().locale === 'en-u-kf-upper-kn' &&
            b.compare('2','10') > 0 && b.compare('a', 'A') < 0 && b.compare('i.t','it') === 0 &&
            opts.locale === 'en' && opts.collation === 'default' &&
            opts.numeric === false && opts.caseFirst === 'lower' && opts.usage === 'sort' &&
            'é'.localeCompare('e', 'en', {sensitivity:'base', usage:'search'}) === 0;
        ",
    );
    let code = run(compile(
        &Local,
        &source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    drop(source);
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// A supported option replaces a different locale keyword. Identical
/// and unsupported options preserve it. Search uses its own rules.
#[test]
fn specializations() {
    let policy = Policy::default();
    let source = r"
        const tag = 'en-u-co-eor';
        const emoji = Intl.Collator(tag, { collation: 'EMOJI' });
        const europe = Intl.Collator(tag, { usage: 'sort', collation: 'EOR' });
        const other = Intl.Collator(tag, { collation: 'phonebk' });
        const search = Intl.Collator(tag, { usage: 'search', collation: 'emoji' });
        emoji.resolvedOptions().locale === 'en' && emoji.resolvedOptions().collation === 'emoji' &&
            emoji.compare('🏳‍🌈', '🏳️‍🌈') === 0 && emoji.compare('😀', '🙂') < 0 &&
            europe.resolvedOptions().locale === tag && europe.compare('ʔ', '') === 0 &&
            other.resolvedOptions().locale === tag && other.resolvedOptions().collation === 'eor' &&
            search.resolvedOptions().collation === 'default' && search.resolvedOptions().locale === 'en' &&
            search.compare('각','가ᄀ') === 0 && 'ʔ'.localeCompare('', tag) === 0;
    ";
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// The collation inventory is a fresh, sorted array of canonical names.
/// Each advertised order is selectable without a matching locale keyword.
#[test]
fn supported_collations() {
    let policy = Policy::default();
    let source = r"
        let count = 0;
        const key = { toString() { count += 1; return 'collation'; } };
        const first = Intl.supportedValuesOf(key);
        first[0] = null;
        const orders = Intl.supportedValuesOf('collation');
        const locales = ['ar', 'si', 'en', 'en', 'de', 'ln', 'zh-Hant', 'ko', 'zh', 'es', 'ja', 'zh'];
        count === 1 && first !== orders && orders.length === locales.length &&
            orders.join() === 'compat,dict,emoji,eor,phonebk,phonetic,pinyin,searchjl,stroke,trad,unihan,zhuyin' &&
            orders.every((collation, index) =>
                Intl.Collator(locales[index], {collation}).resolvedOptions().collation === collation);
    ";
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Each recognized language keeps its own default and search order.
/// The two traditional specializations have different contraction rules.
#[test]
fn latin_collators() {
    let source = r"
        const tags = ['es-MX','fr','it','sv','tr','ES-mx'];
        const spanish = Intl.Collator('es-MX-u-co-trad', { collation:'phonebk' });
        const swedish = Intl.Collator('sv', { collation:'trad', sensitivity:'base' });
        const turkish = Intl.Collator('tr', { usage:'search', sensitivity:'base' });
        Intl.Collator.supportedLocalesOf(tags).join() === 'es-MX,fr,it,sv,tr' &&
            new Intl.Locale('sv').getCollations().join() === 'emoji,eor,trad' &&
            new Intl.Locale('es').getCollations().join() === 'emoji,eor,trad' &&
            spanish.resolvedOptions().locale === 'es-u-co-trad' &&
            spanish.compare('ll','lz') > 0 && 'll'.localeCompare('lz','es') < 0 &&
            'LL'.localeCompare('LL·','es-u-co-trad',{sensitivity:'base'}) === 0 &&
            'll'.localeCompare('ll·','es-u-co-trad',{sensitivity:'accent',ignorePunctuation:true}) < 0 &&
            swedish.resolvedOptions().locale === 'sv' && swedish.compare('v','W') === 0 &&
            swedish.compare('ä','z') > 0 && 'ä'.localeCompare('z','fr') < 0 &&
            Intl.Collator(['it','tr']).resolvedOptions().locale === 'it' &&
            turkish.compare('I','ı') === 0 && turkish.compare('i','İ') === 0 &&
            turkish.compare('I','i') < 0;
    ";
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// Contractions, expansions and script ordering follow the selected
/// specialization. Both languages inherit search without local overrides.
#[test]
fn lingala_and_sinhala() {
    let source = r"
        const ln = 'ln-u-co-phonetic';
        const si = 'si-u-co-dict';
        const phonetic = Intl.Collator(ln, {collation:'dict', sensitivity:'base'});
        const dict = Intl.Collator('si-LK', {collation:'DICT'});
        const search = Intl.Collator(si, {usage:'search'});
        Intl.Collator.supportedLocalesOf(['LN-cd','si-LK',ln,si,'ln-CD']).join() ===
            'ln-CD,si-LK,ln-u-co-phonetic,si-u-co-dict' &&
            new Intl.Locale('ln').getCollations().join() === 'emoji,eor,phonetic' &&
            new Intl.Locale('si').getCollations().join() === 'dict,emoji,eor' &&
            phonetic.resolvedOptions().locale === ln &&
            phonetic.compare('ngb','ngz') > 0 && phonetic.compare('NGb','ngz') < 0 &&
            phonetic.compare('ngb','NgB') === 0 && 'ngb'.localeCompare('ngz','ln') < 0 &&
            'ngb\u0323'.localeCompare('ngḅ',ln) === 0 &&
            'ɔ'.localeCompare('o','ln',{sensitivity:'base'}) === 0 &&
            'ɔ'.localeCompare('o',ln,{usage:'search',sensitivity:'base'}) > 0 &&
            dict.resolvedOptions().locale === 'si' && dict.resolvedOptions().collation === 'dict' &&
            dict.compare('ඥ','ඣ') < 0 && 'ඥ'.localeCompare('ඣ','si') > 0 &&
            dict.compare('ඥ','ජ්ඤ') > 0 && 'ඥ'.localeCompare('ජ්ඤ',si,{sensitivity:'base'}) === 0 &&
            dict.compare('අ','क') < 0 && dict.compare('क','a') < 0 &&
            search.resolvedOptions().locale === 'si' && search.compare('क','a') > 0;
    ";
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

/// Arabic sort reorders the script and tailors letters, marks and
/// presentation forms. Compatibility and search remain distinct orders.
#[test]
fn arabic() {
    let source = r"
        const tag = 'ar-u-co-compat';
        const standard = Intl.Collator('ar-EG');
        const classic = Intl.Collator(tag);
        const search = Intl.Collator(tag, {usage:'search'});
        Intl.Collator.supportedLocalesOf(['ar-EG',tag]).join() === 'ar-EG,ar-u-co-compat' &&
            new Intl.Locale('ar').getCollations().join() === 'compat,emoji,eor' &&
            standard.resolvedOptions().locale === 'ar' &&
            classic.resolvedOptions().locale === tag && search.resolvedOptions().locale === 'ar' &&
            standard.compare('ة','ت') < 0 && classic.compare('ة','ت') > 0 &&
            standard.compare('ى','ي') < 0 && classic.compare('ى','ي') > 0 &&
            'ة'.localeCompare('ت', 'ar', {collation: 'COMPAT'}) > 0 &&
            standard.compare('أ','ا\u0654') === 0 && standard.compare('ة','ﺔ') === 0 &&
            'آ'.localeCompare('ءا','ar',{sensitivity:'base'}) === 0 &&
            standard.compare('آ','ءا') > 0 && standard.compare('ﷲ','الله') > 0 &&
            standard.compare('َب','بَ') > 0 &&
            standard.compare('ب','a') < 0 && classic.compare('ب','a') < 0 &&
            search.compare('ب','a') > 0 && search.compare('ت','ة') < 0;
    ";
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

/// Korean sort compares Hanja by Hangul reading. Korean search includes
/// archaic Jamo and retains the root search expansions used in its resets.
#[test]
fn korean() {
    let source = r"
        const standard = Intl.Collator('ko-KR');
        const base = Intl.Collator('ko',{sensitivity:'base'});
        const search = Intl.Collator('ko-u-co-emoji',{usage:'search'});
        Intl.Collator.supportedLocalesOf(['ko-kr','ko','KO-KR']).join() === 'ko-KR,ko' &&
            standard.resolvedOptions().locale === 'ko' && search.resolvedOptions().locale === 'ko' &&
            base.compare('한국','韓國') === 0 && standard.compare('한국','韓國') < 0 &&
            standard.compare('가','伽') < 0 && standard.compare('伽','佳') < 0 &&
            standard.compare('각','각') === 0 && '각'.localeCompare('角','ko',{sensitivity:'base'}) === 0 &&
            standard.compare('힣','𠀀') < 0 && standard.compare('𠀀','a') < 0 &&
            standard.compare('\u11fa','\u1100\u1102') > 0 &&
            search.compare('\u11fa','\u1100\u1102') === 0 &&
            search.compare('\u1197','\u1173\u1175\u116e') === 0 &&
            search.compare('가','伽') < 0 && search.compare('힣','a') > 0 &&
            '가'.localeCompare('a','ko-u-co-emoji') > 0;
    ";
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

/// Korean searchjl remains an explicit collation for sort usage.
/// Compound consonants and overlapping prefix rules survive locale resolution.
#[test]
fn korean_leading_consonants() {
    let source = r"
        const jl = Intl.Collator('ko-u-co-searchjl');
        const base = Intl.Collator('ko', {collation:'searchjl', sensitivity:'base',ignorePunctuation:true});
        const search = Intl.Collator('ko-u-co-searchjl', {usage:'search', sensitivity:'base'});
        new Intl.Locale('ko').getCollations().join() === 'emoji,eor,searchjl,unihan' &&
            jl.resolvedOptions().locale === 'ko-u-co-searchjl' && jl.resolvedOptions().usage === 'sort' &&
            base.resolvedOptions().collation === 'searchjl' &&
            search.resolvedOptions().collation === 'default' && search.compare('각','강') !== 0 &&
            jl.compare('ᄀᄀ','ᄁ') === 0 && jl.compare('ㄲ','ᄁ') > 0 && jl.compare('각','강') < 0 &&
            base.compare('ᄀᄀᄀ','ᄀ') === 0 && base.compare('ᄀᄀᄀ','ᄁᄀ') < 0 &&
            base.compare('ᄀ-ᄀ','ᄀ') > 0 && base.compare('깎','가') === 0 &&
            '박'.localeCompare('봄','ko-u-co-searchjl',{sensitivity:'base'}) === 0;
    ";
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

/// Chinese default and keyword orders share pinyin tone mappings.
/// Regional and script prefixes select stroke while search inherits root.
#[test]
fn chinese() {
    let source = r"
        const pinyin = Intl.Collator('zh');
        const hant = Intl.Collator('zh-Hant-HK');
        const tw = Intl.Collator('zh-TW');
        const zhuyin = Intl.Collator('zh-u-co-zhuyin');
        const search = Intl.Collator('zh-Hant-u-co-pinyin', {usage:'search'});
        Intl.Collator.supportedLocalesOf(['zh-Hant','zh-MO','zh','zh-hant']).join() === 'zh-Hant,zh-MO,zh' &&
            new Intl.Locale('zh-Hant').getCollations().join() === 'emoji,eor,pinyin,stroke,unihan,zhuyin' &&
            hant.resolvedOptions().locale === 'zh-Hant' && tw.resolvedOptions().locale === 'zh-TW' &&
            zhuyin.resolvedOptions().collation === 'zhuyin' &&
            pinyin.compare('吖','一') < 0 && hant.compare('吖','一') > 0 && tw.compare('吖','一') > 0 &&
            '吖'.localeCompare('一','zh-HK',{collation:'pinyin'}) < 0 &&
            hant.compare('一','八') < 0 && zhuyin.compare('一','八') > 0 &&
            pinyin.compare('重','大') > 0 && pinyin.compare('重庆','大') < 0 &&
            pinyin.compare('ā','á') < 0 && pinyin.compare('ê\u0301','ế') === 0 &&
            hant.compare('ㄅ','a') < 0 && pinyin.compare('ㄅ','a') > 0 &&
            pinyin.compare('一','⼀') < 0 && '(一)'.localeCompare('㈠','zh',{sensitivity:'base'}) === 0 &&
            search.resolvedOptions().locale === 'zh-Hant' && search.compare('中','a') > 0;
    ";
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

/// The shared radical order retains local script, kana and tone settings.
/// Japanese era symbols and Korean Hanja use their own Unihan expansions.
#[test]
fn unihan() {
    let source = r"
        const japanese = Intl.Collator('ja-u-co-unihan');
        const korean = Intl.Collator('ko', {collation:'unihan', sensitivity:'base'});
        const zh = Intl.Collator('zh-Hant-u-co-unihan');
        new Intl.Locale('ja').getCollations().join() === 'emoji,eor,unihan' &&
            japanese.resolvedOptions().locale === 'ja-u-co-unihan' &&
            korean.resolvedOptions().collation === 'unihan' &&
            zh.resolvedOptions().locale === 'zh-Hant-u-co-unihan' &&
            japanese.compare('㋿','令和') > 0 && japanese.compare('あ','ア') === 0 &&
            japanese.compare('い','一') < 0 && japanese.compare('a','一') < 0 &&
            korean.compare('韓','한') > 0 && korean.compare('a','一') > 0 &&
            zh.compare('ā','á') < 0 && zh.compare('a','一') > 0 &&
            '𠀀'.localeCompare('中','zh-TW',{collation:'unihan'}) < 0 &&
            zh.compare('\uFDD0幺','乡') === 0 && zh.compare('\uFDD0爿','丬') === 0;
    ";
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

/// Japanese sort observes JIS order and the preceding kana. Search
/// inherits root rules and must not share the sort customization.
#[test]
fn japanese_collators() {
    let source = r"
        const c = Intl.Collator(['ja-JP', 'en']);
        const s = Intl.Collator('ja', {usage:'search'});
        Intl.Collator.supportedLocalesOf(['ja-JP']).join() === 'ja-JP' &&
            c.resolvedOptions().locale === 'ja' && !c.resolvedOptions().ignorePunctuation &&
            s.resolvedOptions().locale === 'ja' && s.resolvedOptions().usage === 'search' &&
            c.compare('亜','一') < 0 && s.compare('亜','一') > 0 &&
            c.compare('あ','ア') === 0 && s.compare('あ','ア') < 0 &&
            c.compare('あゝ','ああ') < 0 && 'あー'.localeCompare('あぁ','ja') < 0 &&
            c.compare('Ａ','A') === 0 && c.compare('㋿','令和') < 0;
    ";
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// Static locale lists, specialization inventories and resolved options
/// agree. Unsupported options cannot replace a supported keyword.
#[test]
fn installed_locales() {
    let source = r"
        let reads = '';
        let list = ['qaa', { toString(){ reads += 'D'; return 'deu-u-co-phonebk'; } }, 'th-TH'];
        const tags = Intl.Collator.supportedLocalesOf(list, {
            get localeMatcher(){ reads += 'M'; return 'lookup'; }
        });
        const book = Intl.Collator(list, {
            get collation(){ reads += 'C'; list[1] = 'en'; return 'pinyin'; }
        });
        const tag = 'de-u-co-phonebk';
        const same = Intl.Collator(tag, {collation:'PHONEBK'});
        const other = Intl.Collator(tag, {collation:'eor'});
        const search = Intl.Collator(tag, {usage:'search', sensitivity:'base'});
        reads === 'DMDC' && tags.join() === 'de-u-co-phonebk,th-TH' &&
            new Intl.Locale('de-DE').getCollations().join() === 'emoji,eor,phonebk' &&
            new Intl.Locale('th').getCollations().join() === 'emoji,eor' &&
            book.resolvedOptions().collation === 'phonebk' &&
            book.resolvedOptions().locale === tag && same.resolvedOptions().locale === tag &&
            other.resolvedOptions().locale === 'de' && other.resolvedOptions().collation === 'eor' &&
            search.resolvedOptions().locale === 'de' && search.resolvedOptions().collation === 'default' &&
            book.compare('Ö','OE') > 0 && 'Ö'.localeCompare('OE','de') < 0 &&
            search.compare('Müller','Mueller') === 0 &&
            Intl.Collator('en', {collation:'phonebk'}).resolvedOptions().collation === 'default';
    ";
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// Sort and search have separate defaults. Supported case keywords and
/// explicit options override them in both modes, including localeCompare.
#[test]
fn upper_first_locales() {
    let source = r"
        const da = Intl.Collator('da-DK');
        const search = Intl.Collator('da', {usage:'search'});
        const mt = Intl.Collator('mt');
        const keyword = Intl.Collator('mt-u-kf-upper', {usage:'search'});
        const override = Intl.Collator('da-u-kf-lower-kn', {usage:'search', caseFirst:'upper'});
        const fi = Intl.Collator('fi-u-co-trad', {sensitivity:'base'});
        Intl.Collator.supportedLocalesOf(['da','mt','fi','no','nb','nn']).join() === 'da,mt,fi,no,nb,nn' &&
            new Intl.Locale('fi').getCollations().join() === 'emoji,eor,trad' &&
            da.resolvedOptions().caseFirst === 'upper' && da.compare('A','a') < 0 &&
            search.resolvedOptions().caseFirst === 'false' && search.compare('A','a') > 0 &&
            da.compare('z','å') < 0 && search.compare('æ','ø') < 0 &&
            'A'.localeCompare('a','da',{caseFirst:'lower'}) > 0 &&
            mt.compare('A','a') < 0 && mt.compare('ġ','g') < 0 && mt.compare('għ','h') < 0 &&
            keyword.resolvedOptions().locale === 'mt-u-kf-upper' && keyword.compare('A','a') < 0 &&
            override.resolvedOptions().locale === 'da-u-kn' && override.compare('A','a') < 0 &&
            fi.resolvedOptions().collation === 'trad' && fi.compare('w','v') === 0 &&
            'w'.localeCompare('v','fi',{sensitivity:'base'}) > 0 &&
            ['no','nb','nn'].every(tag => Intl.Collator(tag).compare('ø','å') < 0);
    ";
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

/// Thai sort uses shifted punctuation by default. Search uses distinct
/// locale data, and an explicit boolean overrides either default.
#[test]
fn punctuation_defaults() {
    let source = r"
        const sort = Intl.Collator('th-TH');
        const search = Intl.Collator('th', {usage:'search'});
        const unshifted = Intl.Collator('th', {ignorePunctuation:false});
        const specialized = Intl.Collator('th-u-co-eor');
        sort.resolvedOptions().locale === 'th' && sort.resolvedOptions().ignorePunctuation &&
            sort.compare('กฯๆ','ก') === 0 && 'ก'.localeCompare('a','th') < 0 &&
            sort.compare('ฺ','a') < 0 && sort.compare('a','ໞ') < 0 &&
            sort.compare('เก','ข') < 0 && sort.compare('ເໞ','a') > 0 &&
            !search.resolvedOptions().ignorePunctuation && search.compare('ก','a') > 0 &&
            !unshifted.resolvedOptions().ignorePunctuation && unshifted.compare('กฯ','ก') > 0 &&
            specialized.resolvedOptions().ignorePunctuation && specialized.compare('!a','a') === 0;
    ";
    let code = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&code)).unwrap(), Value::Boolean(true));
    }
}

/// Mixed-script decimal digits form one run. Equal strings must have
/// the same relative order even when a third shares an initial digit.
#[test]
fn numeric_prefix() {
    let source = r"
        const compare = Intl.Collator('th', { numeric: true }).compare;
        compare('2๘', '28') === 0 && compare('28', '2a') > 0 && compare('2๘', '2a') > 0 &&
            compare('0', '๐') === 0 && compare('๐', '0๐') === 0 && compare('0', '0๐') === 0;
    ";
    let policy = Policy::default();
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    assert_eq!(
        run(Realm::new(&Local, &policy).execute(&program)).unwrap(),
        Value::Boolean(true)
    );
}

/// Convert the two operands before reading locales or options. Each getter
/// sees its original receiver and mutations are visible to subsequent reads.
#[test]
fn guest_effect_order() {
    let policy = Policy::default();
    let source = r"
        let seen = '';
        const left = { toString() { seen += 'L'; return '10'; } };
        const right = { toString() { seen += 'R'; return '2'; } };
        const tags = {
            get length() { seen += 'l'; return 1; },
            get 0() { seen += 't'; return 'en'; }
        };
        const settings = Object.create({
            get usage() { seen += 'u'; this.number = 1; return 'sort'; },
            get localeMatcher() { seen += 'm'; return 'lookup'; },
            get collation() { seen += 'c'; return 'standard'; },
            get numeric() { seen += 'n'; return this.number; },
            get caseFirst() {
                seen += 'k';
                return { toString() { seen += 'f'; return 'upper'; } };
            },
            get sensitivity() { seen += 's'; return 'variant'; },
            get ignorePunctuation() { seen += 'p'; return false; }
        });
        String.prototype.localeCompare.call(left, right, tags, settings) > 0 &&
            seen === 'LRltumcnkfsp' && settings.number === 1;
    ";
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Numeric ties stay stable when sort calls a bound comparator. An
/// exception during the first conversion leaves the second untouched.
#[test]
fn comparator_callbacks() {
    let policy = Policy::default();
    let source = r"
        const cmp = Intl.Collator('en', { numeric: true }).compare;
        const sorted = ['10', '𝟐', '02', '1'].sort(cmp);
        const sentinel = {};
        let seen = false;
        let caught;
        const left = { toString() { throw sentinel; } };
        const right = { toString() { seen = true; return 'x'; } };
        try { cmp(left, right); } catch (error) { caught = error; }
        !seen && caught === sentinel && sorted[0] === '1' &&
            sorted[1] === '𝟐' && sorted[2] === '02' && sorted[3] === '10';
    ";
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Primitive option getters observe a single wrapper. The new target
/// controls the prototype independently of the constructor's internal slots.
#[test]
fn options_receiver() {
    let policy = Policy::default();
    let source = r"
        let saved;
        Object.defineProperty(Number.prototype, 'usage', {
            get() { saved = this; return 'sort'; }
        });
        Object.defineProperty(Number.prototype, 'numeric', {
            get() { return this === saved; }
        });
        function Custom() {}
        Custom.prototype = Object.create(Intl.Collator.prototype);
        const c = Reflect.construct(Intl.Collator, ['en', 5], Custom);
        Object.getPrototypeOf(c) === Custom.prototype &&
            c.resolvedOptions().numeric && c.compare('9', '10') < 0;
    ";
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// A prototype trap can revoke the new target. A primitive result requires
/// a realm lookup and fails before options, while an object result succeeds.
#[test]
fn revoked_new_target() {
    let policy = Policy::default();
    let source = r"
        let seen = '';
        const proto = Object.create(Intl.Collator.prototype);
        const a = Proxy.revocable(function () {}, { get(t, k, receiver) {
            if (k !== 'prototype' || receiver !== a.proxy) throw 1;
            seen += 'a';
            a.revoke();
            return proto;
        } });
        const settings = { get numeric() { seen += 'n'; return 1n; } };
        const c = Reflect.construct(Intl.Collator, ['en', settings], a.proxy);
        const b = Proxy.revocable(function () {}, { get(t, k) {
            seen += 'b';
            b.revoke();
            return null;
        } });
        let failed = false;
        try { Reflect.construct(Intl.Collator, ['en', settings], b.proxy); }
        catch (error) { failed = error instanceof TypeError; }
        failed && seen === 'anb' && Object.getPrototypeOf(c) === proto &&
            c.compare(9007199254740993n, 9007199254740992n) > 0;
    ";
    let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
}

/// Wrong brands, malformed options and abrupt conversions raise guest
/// errors. The complete locale list must be checked before any options.
#[test]
fn guest_errors() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    for (source, kind) in [
        ("Intl.Collator.prototype.compare", ErrorKind::Type),
        ("Intl.Collator.prototype.resolvedOptions()", ErrorKind::Type),
        ("Intl.Collator(['en','bad_tag'], null)", ErrorKind::Range),
        ("Intl.Collator('en', null)", ErrorKind::Type),
        ("Intl.Collator('en',{usage:'Sort'})", ErrorKind::Range),
        (
            "Intl.Collator('en',{localeMatcher:'best-fit'})",
            ErrorKind::Range,
        ),
        ("Intl.Collator('en',{collation:'x'})", ErrorKind::Range),
        ("Intl.Collator('en',{caseFirst:'true'})", ErrorKind::Range),
        ("Intl.Collator('en',{sensitivity:''})", ErrorKind::Range),
        (
            "Intl.Collator().compare(Symbol.iterator, 0)",
            ErrorKind::Type,
        ),
        ("String.prototype.localeCompare.call(null)", ErrorKind::Type),
        (
            "''.localeCompare(Symbol.iterator, 'bad_tag')",
            ErrorKind::Type,
        ),
    ] {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        let outcome = run(realm.execute(&program));
        let Err(ExecutionError::Exception(error)) = outcome else {
            panic!("expected {kind:?} for {source}, observed {outcome:?}")
        };
        assert_eq!(realm.error_kind(error).unwrap(), Some(kind), "{source}");
    }
}

/// Both encodings preserve comparator identity, settings and work charges.
/// A stricter restore can eliminate all remaining fuel.
#[test]
fn restored_comparator() {
    let policy = Policy::default();
    let before = run(compile(
        &Local,
        r"
            var c = Intl.Collator('en-u-kn-kf-upper-co-emoji', { ignorePunctuation: true });
            var cmp = c.compare;
            var aliases = { collator: c, compare: cmp };
            var other = Intl.Collator('en', { collation: 'eor' });
            var de = Intl.Collator('de-u-co-phonebk-kf-upper-kn-false');
            var german = de.compare;
            var search = Intl.Collator('de', {usage: 'search', sensitivity: 'base'});
            var findWord = search.compare;
            var th = Intl.Collator('th');
            var es = Intl.Collator('es-u-co-trad');
            var sv = Intl.Collator('sv', {collation:'trad', sensitivity:'base'});
            var ja = Intl.Collator('ja');
            var japanese = ja.compare;
            var ln = Intl.Collator('ln-u-co-phonetic-kf-upper-kn-false');
            var si = Intl.Collator('si', {collation:'dict', sensitivity:'base'});
            var sinhala = si.compare;
            var ar = Intl.Collator('ar-u-co-compat');
            var arabic = ar.compare;
            var ko = Intl.Collator('ko', {sensitivity:'base'});
            var korean = ko.compare;
            var zh = Intl.Collator('zh-Hant-u-co-pinyin-kf-upper-kn-false');
            var chinese = zh.compare;
            var tw = Intl.Collator('zh-TW');
            var uni = Intl.Collator('ja-u-co-unihan');
            var byRadical = uni.compare;
            var jl = Intl.Collator('ko-u-co-searchjl', {sensitivity:'base'});
            var da = Intl.Collator('da'), upper = da.compare;
            var fi = Intl.Collator('fi-u-co-trad', {sensitivity:'base'});
        ",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    let after = run(compile(
        &Local,
        r"
            c === aliases.collator && cmp === c.compare && cmp === aliases.compare &&
                c.resolvedOptions().locale === 'en-u-co-emoji-kf-upper-kn' &&
                other.resolvedOptions().locale === 'en' && other.compare('ʔ', '') === 0 &&
                de.resolvedOptions().locale === 'de-u-co-phonebk-kf-upper-kn-false' &&
                german === de.compare && german('Ä','AE') > 0 &&
                search.resolvedOptions().usage === 'search' && search.compare === findWord &&
                findWord('Müller','Mueller') === 0 && findWord('Müller','Muller') !== 0 &&
                th.resolvedOptions().locale === 'th' && th.compare('ฯ', '') === 0 &&
                es.resolvedOptions().locale === 'es-u-co-trad' && es.compare('ch','cz') > 0 &&
                sv.resolvedOptions().collation === 'trad' && sv.compare('w','v') === 0 &&
                ja.resolvedOptions().locale === 'ja' && japanese === ja.compare &&
                japanese('がゝ', 'ガヽ') === 0 && japanese('亜','一') < 0 &&
                ln.resolvedOptions().locale === 'ln-u-co-phonetic-kf-upper-kn-false' &&
                ln.compare('kp','kz') > 0 && ln.compare('KP','kp') < 0 &&
                si.resolvedOptions().collation === 'dict' && sinhala === si.compare &&
                sinhala('ඥ','ජ්ඤ') === 0 && sinhala('ක','a') < 0 &&
                ar.resolvedOptions().locale === 'ar-u-co-compat' && arabic === ar.compare &&
                arabic('ة','ت') > 0 && arabic('ب','a') < 0 &&
                ko.resolvedOptions().locale === 'ko' && korean === ko.compare &&
                korean('한국','韓國') === 0 && korean('가','a') < 0 &&
                zh.resolvedOptions().locale === 'zh-Hant-u-co-pinyin-kf-upper-kn-false' &&
                chinese === zh.compare && chinese('重庆','大') < 0 && chinese('吖','一') < 0 &&
                tw.resolvedOptions().locale === 'zh-TW' && tw.compare('吖','一') > 0 &&
                uni.resolvedOptions().locale === 'ja-u-co-unihan' && byRadical === uni.compare &&
                byRadical('𠀀','中') < 0 && byRadical('㋿','令和') > 0 &&
                jl.resolvedOptions().locale === 'ko-u-co-searchjl' && jl.compare('ᄀᄀᄀ','깍') === 0 &&
                da.resolvedOptions().caseFirst === 'upper' && da.compare === upper && upper('A','a') < 0 &&
                fi.resolvedOptions().locale === 'fi-u-co-trad' && fi.compare('v','w') === 0 &&
                cmp('🏳️‍🌈', '🏳‍🌈') === 0 &&
                cmp('Z', 'z') < 0 && cmp('!2', '10') < 0 && cmp('!2', '2') === 0;
        ",
        CompileOptions::default(),
        &policy,
    ))
    .unwrap();
    for encoding in [Encoding::Fixed, Encoding::Varint] {
        let realm = Realm::new(&Local, &policy);
        run(realm.execute(&before)).unwrap();
        let mut output = Output::new(encoding);
        let checkpoint = realm.snapshot(&mut output).unwrap();
        let restored = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        for instance in [&realm, &restored] {
            assert_eq!(run(instance.execute(&after)).unwrap(), Value::Boolean(true));
        }
        let a = realm.snapshot(&mut Output::new(encoding)).unwrap();
        let b = restored.snapshot(&mut Output::new(encoding)).unwrap();
        assert_eq!(
            a.budget().used(Resource::Fuel),
            b.budget().used(Resource::Fuel)
        );
        let mut policy = Policy::permissive();
        policy.set(
            Resource::Fuel,
            Limit::Finite(checkpoint.budget().used(Resource::Fuel)),
        );
        let restricted = run(Realm::restore(
            &Local,
            &policy,
            &checkpoint,
            &mut output.input(),
        ))
        .unwrap();
        assert!(matches!(
            run(restricted.execute(&after)),
            Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
        ));
    }
}

/// A cache hit must charge the same work as a fresh compilation. Even
/// under the permissive preset, comparison fuel failures bypass guest catch.
#[test]
fn cached_comparison_fuel() {
    let policy = Policy::permissive();
    let options = CompileOptions::default();
    let source = String::from(
        r"
        const cmp = Intl.Collator('en-u-kn').compare;
        const left = 'é𝟐'.repeat(512);
        const right = 'e\u030102'.repeat(512);
        let done = false;
        try { done = cmp(left, right) === 0; }
        catch (error) { done = false; }
        done;
    ",
    );
    let fresh = run(compile(&Local, &source, options, &policy)).unwrap();
    let cached = run(import_cache(
        &Local,
        &source,
        options,
        &policy,
        &mut export_cache(&fresh),
    ))
    .unwrap();
    drop(source);
    let realm = Realm::new(&Local, &policy);
    assert_eq!(run(realm.execute(&fresh)).unwrap(), Value::Boolean(true));
    let checkpoint = realm.snapshot(&mut Output::new(Encoding::Fixed)).unwrap();
    let used = checkpoint.budget().used(Resource::Fuel);
    for code in [&fresh, &cached] {
        for mut preset in [Policy::default(), Policy::permissive()] {
            preset.set(Resource::Fuel, Limit::Finite(used));
            let exact = Realm::new(&Local, &preset);
            assert_eq!(run(exact.execute(code)).unwrap(), Value::Boolean(true));
            // Exhaust within the comparison and at the final charged unit.
            for remaining in [used - 512, used - 1] {
                preset.set(Resource::Fuel, Limit::Finite(remaining));
                let short = Realm::new(&Local, &preset);
                assert!(matches!(
                    run(short.execute(code)),
                    Err(ExecutionError::Fault(Fault::Exhausted(Resource::Fuel)))
                ));
            }
        }
    }
}

/// Nested comparator calls from operand conversion use guest frames.
/// Increasing guest depth must not cause recursive native dispatch.
#[test]
fn native_stack() {
    thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let policy = Policy::permissive();
            let source = r"
            let n = 64;
            const cmp = Intl.Collator('en-u-kn').compare;
            const a = { toString() {
                if (--n > 0 && cmp(a, 10) >= 0) throw 'order';
                return '2';
            }};
            cmp(a, 10) < 0 && n === 0;
        ";
            let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        })
        .unwrap()
        .join()
        .unwrap();
}
