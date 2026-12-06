//! Build the English label and metazone period tables from CLDR.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::{env, fs};

use cldr_xml::{Element, select, without_comments};
use gregorian::Date;
use time_zone::{Zone, region_names};

#[derive(Debug)]
struct Names {
    standard: String,
    daylight: Option<String>,
    generic: Option<String>,
}

impl Names {
    fn read(xml: Element<'_>, inherited: Option<&str>) -> Self {
        let standard = xml
            .field("standard", "alt", None)
            .or_else(|| inherited.map(str::to_owned))
            .unwrap();
        let daylight = xml.field("daylight", "alt", None);
        let generic = xml.field("generic", "alt", None);
        assert_eq!(daylight.is_some(), generic.is_some());
        Self {
            daylight,
            generic,
            standard,
        }
    }

    fn width(&self) -> usize {
        width(&self.standard)
            .max(self.daylight.as_deref().map_or(0, width))
            .max(self.generic.as_deref().map_or(0, width))
    }
}

struct Period {
    start: i64,
    end: i64,
    form: u8,
    offsets: Option<(i32, i32)>,
}

impl Period {
    fn read(xml: Element<'_>, forms: &BTreeMap<&str, u8>) -> Self {
        let offsets = match (xml.attr("stdOffset"), xml.attr("dstOffset")) {
            (Some(standard), Some(daylight)) => Some((seconds(standard), seconds(daylight))),
            (None, None) => None,
            _ => panic!("incomplete offset pair"),
        };
        let start = millis(xml.attr("from").unwrap_or("1970-01-01 00:00"));
        let end = millis(xml.attr("to").unwrap_or("9999-12-31 23:59"));
        assert!(start < end);
        Self {
            start,
            end,
            form: forms[xml.attr("mzone").unwrap()],
            offsets,
        }
    }
}

fn main() {
    let mut paths = env::args_os().skip(1);
    let mut read = || without_comments(&fs::read_to_string(paths.next().unwrap()).unwrap());
    let english = read();
    let root = read();
    let meta = read();
    assert!(paths.next().is_none());
    let en = select(&english, "timeZoneNames").next().unwrap();
    let root = select(&root, "timeZoneNames").next().unwrap();
    let territories = select(&english, "territories").next().unwrap();
    let mut cities = locations(en, root, territories, &meta);

    let mut maximum = cities.values().map(|name| width(name)).max().unwrap();
    let mut forms = BTreeMap::new();
    let inherited = standards(en, root);
    println!("Tables {{ forms: &[");
    for xml in select(en.body(), "metazone") {
        let id = xml.attr("type").unwrap();
        let index = u8::try_from(forms.len()).unwrap();
        assert!(forms.insert(id, index).is_none());
        let alias = inherited.get(id).map(String::as_str);
        let long = Names::read(select(xml.body(), "long").next().unwrap(), alias);
        let short = select(xml.body(), "short")
            .next()
            .map(|s| Names::read(s, None));
        maximum = maximum
            .max(long.width())
            .max(short.as_ref().map_or(0, Names::width));
        println!("Forms {{ long: {long:?}, short: {short:?} }},");
    }

    let mut histories = BTreeMap::new();
    for xml in select(&meta, "timezone") {
        let id = xml.attr("type").unwrap();
        let zone = named(id).unwrap_or_else(|| panic!("unrecognized CLDR zone {id}"));
        let periods: Vec<_> = select(xml.body(), "usesMetazone")
            .map(|entry| Period::read(entry, &forms))
            .collect();
        assert!(periods.windows(2).all(|p| p[0].end <= p[1].start));
        assert!(histories.insert(zone.token(), periods).is_none(), "{id}");
    }

    println!("], width: {maximum}, zones: &[");
    for token in 0..=u16::MAX {
        let Some(zone) = Zone::from_token(Zone::VERSION, token) else {
            break;
        };
        let location = cities.remove(&token);
        let periods = histories.remove(&token).unwrap_or_default();
        assert!(zone == zone.primary() || location.is_none() && periods.is_empty());
        println!("Entry {{ location: {location:?}, periods: &[");
        for Period {
            start,
            end,
            form,
            offsets,
        } in periods
        {
            let start = literal(start);
            let end = literal(end);
            println!(
                "Period {{ start: {start}, end: {end}, form: {form}, offsets: {offsets:?} }},"
            );
        }
        println!("] }},");
    }
    assert!(cities.is_empty() && histories.is_empty());
    println!("] }}");
}

// The root data supplies the standard form through a metazone alias
// where English defines only the daylight and generic forms.
fn standards<'a>(en: Element<'_>, root: Element<'a>) -> BTreeMap<&'a str, String> {
    let mut inherited = BTreeMap::new();
    for xml in select(root.body(), "metazone") {
        let alias = select(xml.body(), "alias").next().unwrap();
        assert_eq!(alias.attr("source"), Some("locale"));
        let id = alias
            .attr("path")
            .unwrap()
            .strip_prefix("../../metazone[@type='")
            .unwrap()
            .strip_suffix("']/long")
            .unwrap();
        let target = select(en.body(), "metazone")
            .find(|e| e.attr("type") == Some(id))
            .unwrap();
        let long = select(target.body(), "long").next().unwrap();
        let standard = long.field("standard", "alt", None).unwrap();
        assert!(
            inherited
                .insert(xml.attr("type").unwrap(), standard)
                .is_none()
        );
    }
    inherited
}

fn locations(
    en: Element<'_>,
    root: Element<'_>,
    territories: Element<'_>,
    meta: &str,
) -> BTreeMap<u16, String> {
    let format = en.field("regionFormat", "type", None).unwrap();
    assert!(format.contains("{0}"));
    let mut cities = BTreeMap::new();
    for names in [root, en] {
        for xml in select(names.body(), "zone") {
            if let Some(city) = xml.field("exemplarCity", "alt", None)
                && let Some(zone) = named(xml.attr("type").unwrap())
            {
                cities.insert(zone.token(), city);
            }
        }
    }
    let mut primary = BTreeMap::new();
    for xml in select(meta, "primaryZone") {
        let zone = named(&xml.text()).unwrap();
        primary.insert(xml.attr("iso3166").unwrap(), zone.token());
    }
    let mut names = BTreeMap::new();
    let short: BTreeMap<_, _> = select(territories.body(), "territory")
        .filter(|t| t.attr("alt") == Some("short"))
        .map(|t| (t.attr("type").unwrap(), t.text()))
        .collect();
    for xml in select(territories.body(), "territory") {
        let region = xml.attr("type").unwrap();
        if region.len() != 2 || xml.attr("alt").is_some() {
            continue;
        }
        let ids = region_names(&region.encode_utf16().collect::<Vec<_>>());
        for id in ids {
            let token = named(id).unwrap().token();
            let place = if ids.len() == 1 || primary.get(region) == Some(&token) {
                short.get(region).cloned().unwrap_or_else(|| xml.text())
            } else if let Some(city) = cities.get(&token) {
                city.clone()
            } else {
                id.rsplit('/').next().unwrap().replace('_', " ")
            };
            assert!(names.insert(token, format.replace("{0}", &place)).is_none());
        }
    }
    names
}

fn named(id: &str) -> Option<Zone> {
    Some(Zone::parse(&id.encode_utf16().collect::<Vec<_>>())?.primary())
}

fn width(text: &str) -> usize {
    text.encode_utf16().count() + text.bytes().filter(u8::is_ascii_digit).count()
}

fn literal(value: i64) -> String {
    let mut digits = value.to_string();
    let mut end = digits.len();
    while end > 3 + usize::from(value < 0) {
        end -= 3;
        digits.insert(end, '_');
    }
    digits
}

fn millis(input: &str) -> i64 {
    let (ymd, hm) = input.split_once(' ').unwrap();
    let mut fields = ymd.split('-');
    let year = fields.next().unwrap().parse().unwrap();
    let month = fields.next().unwrap().parse().unwrap();
    let day = fields.next().unwrap().parse().unwrap();
    assert!(fields.next().is_none());
    let days = Date::new(year, month, day).unwrap().epoch_days();
    let mut time = hm.split(':');
    let hour: i64 = time.next().unwrap().parse().unwrap();
    let minute: i64 = time.next().unwrap().parse().unwrap();
    let second: i64 = time.next().unwrap_or("00").parse().unwrap();
    assert!(time.next().is_none());
    assert!((0..24).contains(&hour) && (0..60).contains(&minute) && (0..60).contains(&second));
    (((i64::from(days) * 24 + hour) * 60 + minute) * 60 + second) * 1000
}

fn seconds(input: &str) -> i32 {
    // All explicit standard/daylight offsets in the pin are whole hours.
    let hours: i32 = input.parse().unwrap();
    assert!(hours.abs() < 24);
    hours * 3600
}
