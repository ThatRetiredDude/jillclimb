//! Style dependencies and display defaults in `Intl.DurationFormat`.

#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_duration::Unit;
use jillclimb_duration_style::{Builder, Locale, Options, Style, UnitStyle, display_name};
use jillclimb_numbering_system::System;

/// Omitted options use automatic short labels. Digital defaults show
/// hours through seconds and pad digits only after a numeric predecessor.
#[test]
fn omitted_styles() {
    let mut short = Builder::new(Locale::English, System::Latn, false, Style::Short);
    let mut digital = Builder::new(Locale::English, System::Arab, true, Style::Digital);
    for unit in Unit::ALL {
        assert_eq!(display_name(unit), format!("{}Display", unit.plural()));
        assert_eq!(short.unit(), Some(unit));
        assert_eq!(short.finish(None), None);
        short.push(None, None).unwrap();
        let resolved = digital.push(None, None).unwrap();
        let style = match unit {
            Unit::Minute | Unit::Second => UnitStyle::TwoDigit,
            unit if unit >= Unit::Hour => UnitStyle::Numeric,
            _ => UnitStyle::Short,
        };
        assert_eq!(resolved.style, style);
        assert_eq!(resolved.always, (Unit::Hour..=Unit::Second).contains(&unit));
    }
    assert_eq!(short.push(None, None), None);
    assert_eq!(short.finish(None), Some(Options::default()));
    assert_eq!(digital.finish(Some(10)), None);
    let options = digital.finish(Some(0)).unwrap();
    assert_eq!(options.locale(), Locale::English);
    assert_eq!(options.extension(), Some(System::Arab));
    assert_eq!(digital.finish(Some(9)).unwrap().digits(), Some(9));
}

/// An explicit unit name defaults to always. A run of numeric units
/// cannot end early and fractional subsecond fields cannot stand alone.
#[test]
fn numeric_suffix() {
    for first in Unit::ALL {
        let mut builder = Builder::new(Locale::English, System::Fullwide, false, Style::Long);
        for unit in Unit::ALL {
            if unit < Unit::Hour {
                assert!(builder.push(Some(UnitStyle::Numeric), None).is_none());
            }
            if !(Unit::Hour..=Unit::Second).contains(&unit) {
                assert!(builder.push(Some(UnitStyle::TwoDigit), None).is_none());
            }
            if first < Unit::Hour || unit < first {
                assert!(builder.push(Some(UnitStyle::Narrow), None).unwrap().always);
            } else {
                if unit > first {
                    assert!(builder.push(Some(UnitStyle::Short), None).is_none());
                }
                if unit > Unit::Second {
                    assert!(builder.push(Some(UnitStyle::Numeric), Some(true)).is_none());
                }
                let next = builder
                    .push((unit == first).then_some(UnitStyle::Numeric), None)
                    .unwrap();
                assert!(next.style.numeric());
                assert_eq!(next.always, unit <= Unit::Second);
            }
        }
        assert_eq!(builder.finish(None).unwrap().extension(), None);
    }
}
