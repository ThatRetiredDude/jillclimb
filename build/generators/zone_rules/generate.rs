//! Compile UTC offset changes from the pinned IANA Zone, Link and Rule records.
//! Only the input syntax used by the default build of this release is needed.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::ops::Range;
use std::{env, fs};

use jillclimb_gregorian::{Date, days_in_month};
use jillclimb_time_zone::Zone;

const DAY: i64 = 86_400;
const CYCLE_YEAR: i32 = 2100;
const CYCLE: i64 = 146_097 * DAY;
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

#[derive(Default)]
struct Database<'a> {
    rules: BTreeMap<&'a str, Vec<Rule>>,
    zones: BTreeMap<&'a str, Vec<Era<'a>>>,
    links: BTreeMap<&'a str, &'a str>,
}

impl<'a> Database<'a> {
    fn read(sources: &'a [String]) -> Self {
        let mut db = Self::default();
        for source in sources {
            let mut name = None;
            for line in source.lines() {
                let text = line.split('#').next().unwrap();
                let fields: Vec<_> = text.split_ascii_whitespace().collect();
                match fields.as_slice() {
                    [] => {}
                    ["Zone", zone, rest @ ..] => {
                        assert!(db.zones.insert(zone, vec![Era::read(rest)]).is_none());
                        name = Some(*zone);
                    }
                    ["Link", target, alias] => {
                        assert!(db.links.insert(alias, target).is_none());
                    }
                    ["Rule", set, from, to, "-", month, on, at, save, _] => {
                        let from: i32 = from.parse().unwrap();
                        assert!(from < CYCLE_YEAR - 1);
                        let to = match *to {
                            "only" => from,
                            "max" => CYCLE_YEAR + 800,
                            year => {
                                let to: i32 = year.parse().unwrap();
                                assert!(to < CYCLE_YEAR - 1);
                                to
                            }
                        };
                        assert!(to >= from);
                        let rules = db.rules.entry(set).or_default();
                        let save = seconds(save);
                        for year in from..=to {
                            rules.push(Rule {
                                at: At::read(year, month, on, at),
                                save,
                            });
                        }
                    }
                    rest => {
                        assert!(text.starts_with(char::is_whitespace));
                        db.zones
                            .get_mut(name.unwrap())
                            .unwrap()
                            .push(Era::read(rest));
                    }
                }
            }
        }
        for rules in db.rules.values_mut() {
            rules.sort_unstable_by_key(|r| r.at.time);
            // UTC conversion cannot reorder these rules.
            assert!(
                rules
                    .windows(2)
                    .all(|pair| pair[1].at.time - pair[0].at.time > 2 * DAY)
            );
        }
        db
    }

    fn changes(&self, name: &str, eras: &[Era<'_>]) -> (Vec<Change>, Vec<Change>) {
        let mut changes: Vec<Change> = Vec::new();
        let mut standards = Vec::new();
        let mut start = i64::MIN;
        for era in eras {
            assert_ne!(start, i64::MAX);
            assert!(i64::from(era.standard).abs() < DAY);
            standards.push(Change {
                instant: start,
                offset: era.standard,
            });
            let prior = changes.last().map_or(era.standard, |change| change.offset);
            let (mut offset, rules) = match self.rules.get(era.rules) {
                Some(rules) => (era.standard, rules.as_slice()),
                None => (era.standard + seconds(era.rules), &[][..]),
            };
            changes.push(Change {
                instant: start,
                offset,
            });
            for rule in rules {
                let instant = rule.at.utc(era.standard, offset);
                if instant >= era.end(offset) {
                    break;
                }
                // zic(8) coalesces a rule in the interval repeated by a
                // Zone continuation. A change of base offset can cancel a
                // simultaneous DST change, leaving no transition at all.
                let overlap = i64::from((prior - offset).max(0));
                offset = era.standard + rule.save;
                if instant <= start + overlap {
                    changes.last_mut().unwrap().offset = offset;
                } else {
                    changes.push(Change { instant, offset });
                }
            }
            let end = era.end(offset);
            assert!(end > changes.last().unwrap().instant);
            start = end;
        }
        assert_eq!(start, i64::MAX);
        changes.dedup_by_key(|change| change.offset);
        standards.dedup_by_key(|change| change.offset);
        for change in &changes {
            assert!(i64::from(change.offset).abs() < DAY);
        }
        // At most one transition can affect the interpretation of a local
        // date-time. Check the invariant across cycle boundaries as well.
        for pair in changes[1..].windows(2) {
            assert!(
                pair[1].instant - pair[0].instant > 2 * DAY,
                "{name}: {pair:?}"
            );
        }
        (changes, standards)
    }

    fn emit(&self) -> Vec<u8> {
        let start = i64::from(Date::new(CYCLE_YEAR, 1, 1).unwrap().epoch_days()) * DAY;
        let mut table = Table::default();
        let mut zones = BTreeMap::new();
        for (&name, eras) in &self.zones {
            let (changes, standards) = self.changes(name, eras);
            let (initial, rest) = changes.split_first().unwrap();
            // The same offset predates both histories. No Zone era
            // boundary remains during the repeating rule cycle.
            assert_eq!(standards.first(), Some(initial));
            assert!(standards.last().unwrap().instant < start);
            let (history, tail) = rest.split_at(rest.partition_point(|c| c.instant < start));
            let (cycle, check) = tail.split_at(tail.partition_point(|c| c.instant < start + CYCLE));
            // Only annual rules remain. Weekdays and leap days recur every
            // 400 years. Verify the resulting transitions and boundary state.
            let check = &check[..check.partition_point(|c| c.instant < start + 2 * CYCLE)];
            assert_eq!(check.len(), cycle.len());
            for (a, b) in cycle.iter().zip(check) {
                assert_eq!((a.instant + CYCLE, a.offset), (b.instant, b.offset));
            }
            if let Some(last) = cycle.last() {
                assert_eq!(last.offset, history.last().unwrap_or(initial).offset);
            }
            zones.insert(
                name,
                (
                    initial.offset,
                    table.store(&standards[1..]),
                    table.store(history),
                    table.store(cycle),
                ),
            );
        }
        for (&name, &target) in &self.links {
            assert!(self.zones.contains_key(target));
            assert!(zones.insert(name, zones[target].clone()).is_none());
        }
        let count = u16::try_from(zones.len()).unwrap();
        assert!(Zone::from_token(Zone::VERSION, count).is_none());
        println!(
            "Tables {{ start: {} * DAY, zones: &jillclimb_time_zone::zone_table![",
            start / DAY
        );
        for token in 0..count {
            let zone = Zone::from_token(Zone::VERSION, token).unwrap();
            assert_eq!(zone.token(), token);
            assert_eq!(zones[zone.name()], zones[zone.primary().name()]);
            if zone != zone.primary().zone() {
                continue;
            }
            let (initial, standard, history, cycle) = &zones[zone.name()];
            println!(
                "{:?} => Offsets {{ initial: {initial}, standard: rows({}, {}), history: rows({}, {}), cycle: rows({}, {}) }},",
                zone.name(),
                standard.start,
                standard.end,
                history.start,
                history.end,
                cycle.start,
                cycle.end
            );
        }
        println!("] }}");
        table.bytes
    }
}

#[derive(Default)]
struct Table {
    bytes: Vec<u8>,
    ranges: BTreeMap<Vec<Change>, Range<usize>>,
}

impl Table {
    fn store(&mut self, changes: &[Change]) -> Range<usize> {
        if let Some(range) = self.ranges.get(changes) {
            return range.clone();
        }
        let start = self.bytes.len() / 12;
        for change in changes {
            self.bytes.extend(change.instant.to_le_bytes());
            self.bytes.extend(change.offset.to_le_bytes());
        }
        let range = start..start + changes.len();
        self.ranges.insert(changes.to_vec(), range.clone());
        range
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Change {
    instant: i64,
    offset: i32,
}

struct Era<'a> {
    standard: i32,
    rules: &'a str,
    until: Option<At>,
}

impl<'a> Era<'a> {
    fn read(fields: &[&'a str]) -> Self {
        let [standard, rules, _, rest @ ..] = fields else {
            panic!("missing offset, rules or format in Zone record");
        };
        let until = rest.first().map(|year| {
            let year = year.parse().unwrap();
            assert!(year < CYCLE_YEAR - 1 && rest.len() <= 4);
            At::read(
                year,
                rest.get(1).unwrap_or(&"Jan"),
                rest.get(2).unwrap_or(&"1"),
                rest.get(3).unwrap_or(&"0"),
            )
        });
        Self {
            standard: seconds(standard),
            rules,
            until,
        }
    }

    fn end(&self, wall: i32) -> i64 {
        self.until
            .as_ref()
            .map_or(i64::MAX, |at| at.utc(self.standard, wall))
    }
}

struct Rule {
    at: At,
    save: i32,
}

struct At {
    time: i64,
    clock: Clock,
}

impl At {
    fn read(year: i32, month: &str, on: &str, at: &str) -> Self {
        let month = u32::try_from(MONTHS.iter().position(|&m| m == month).unwrap() + 1).unwrap();
        let (time, clock) = if let Some(time) = at.strip_suffix('s') {
            (time, Clock::Standard)
        } else if let Some(time) = at.strip_suffix('u') {
            (time, Clock::Universal)
        } else {
            (at, Clock::Wall)
        };
        Self {
            time: i64::from(epoch_days(year, month, on)) * DAY + i64::from(seconds(time)),
            clock,
        }
    }

    fn utc(&self, standard: i32, wall: i32) -> i64 {
        let offset = match self.clock {
            Clock::Wall => wall,
            Clock::Standard => standard,
            Clock::Universal => 0,
        };
        assert!(i64::from(offset).abs() < DAY);
        self.time - i64::from(offset)
    }
}

enum Clock {
    Wall,
    Standard,
    Universal,
}

fn epoch_days(year: i32, month: u32, on: &str) -> i32 {
    let (weekday, day, direction) = if let Some(name) = on.strip_prefix("last") {
        (name, days_in_month(year, month).unwrap(), -1)
    } else if let Some((name, day)) = on.split_once("<=") {
        (name, day.parse().unwrap(), -1)
    } else if let Some((name, day)) = on.split_once(">=") {
        (name, day.parse().unwrap(), 1)
    } else {
        return Date::new(year, month, on.parse().unwrap())
            .unwrap()
            .epoch_days();
    };
    let base = Date::new(year, month, day).unwrap();
    let weekday = i32::try_from(WEEKDAYS.iter().position(|&d| d == weekday).unwrap() + 1).unwrap();
    let delta = weekday - i32::try_from(base.fields().day_of_week).unwrap();
    base.epoch_days() + direction * (direction * delta).rem_euclid(7)
}

fn seconds(field: &str) -> i32 {
    if field == "-" {
        return 0;
    }
    let mut parts = field.trim_start_matches('-').split(':');
    let hours: i32 = parts.next().unwrap().parse().unwrap();
    let minutes: i32 = parts.next().unwrap_or("0").parse().unwrap();
    let seconds: i32 = parts.next().unwrap_or("0").parse().unwrap();
    assert!(parts.next().is_none() && hours <= 25 && minutes < 60 && seconds < 60);
    let value = 3600 * hours + 60 * minutes + seconds;
    if field.starts_with('-') {
        -value
    } else {
        value
    }
}

fn main() {
    let mut args = env::args_os().skip(1);
    let output = args.next().unwrap();
    let sources: Vec<_> = args.map(|arg| fs::read_to_string(arg).unwrap()).collect();
    fs::write(output, Database::read(&sources).emit()).unwrap();
}
