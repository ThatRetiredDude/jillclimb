//! Field order and literals for the installed date locales.
#![no_std]

use core::fmt;

use jillclimb_date_style::{Calendar, Digits, Fields, Language, Month, Name, Settings, Style};

/// A literal is a separator. The renderer omits it before the first field.
pub enum Piece {
    Literal(&'static str),
    Weekday(Name),
    Era(Name),
    Year(Digits),
    Month(Month),
    Day(Digits),
}

#[derive(Clone, Copy)]
pub struct Layout {
    language: Language,
    calendar: Calendar,
    fields: Fields,
}

impl Layout {
    pub const fn new(settings: Settings, fields: Fields) -> Self {
        Self {
            language: settings.language,
            calendar: settings.calendar,
            fields,
        }
    }

    /// ISO dates keep year-month-day order in every language.
    pub fn visit(self, mut emit: impl FnMut(Piece) -> fmt::Result) -> fmt::Result {
        let f = self.fields;
        let iso = self.calendar == Calendar::Iso;
        if self.language.year_first() && !iso {
            return self.year_first(emit);
        }
        let german = matches!(self.language, Language::German | Language::AustrianGerman);
        let day_first =
            !iso && (self.language != Language::English || self.calendar == Calendar::Hebrew);
        let numeric = matches!(f.month, None | Some(Month::Two | Month::Numeric));
        let slash = if matches!(self.language, Language::Arabic | Language::EgyptianArabic) {
            "\u{200f}/"
        } else {
            "/"
        };
        let mut separator = match self.language {
            Language::French | Language::Italian => " ",
            Language::Arabic | Language::EgyptianArabic => "، ",
            Language::English
            | Language::German
            | Language::AustrianGerman
            | Language::Japanese
            | Language::Hindi
            | Language::Korean
            | Language::Chinese => ", ",
        };
        if !iso && let Some(width) = f.weekday {
            emit(Piece::Weekday(width))?;
        }
        if iso && let Some(width) = f.year {
            emit(Piece::Year(width))?;
            separator = if numeric { "-" } else { " " };
        }
        if day_first && let Some(width) = f.day {
            emit(Piece::Literal(separator))?;
            emit(Piece::Day(width))?;
            separator = if german && f.month.is_some() {
                if numeric { "." } else { ". " }
            } else if numeric && self.language != Language::English {
                slash
            } else {
                " "
            };
        }
        if let Some(month) = f.month {
            emit(Piece::Literal(separator))?;
            emit(Piece::Month(month))?;
            separator = if !numeric {
                " "
            } else if iso {
                "-"
            } else if german && f.day.is_some() {
                "."
            } else {
                slash
            };
            if german && !iso && numeric && f.day.is_some() && f.year.is_none() {
                emit(Piece::Literal("."))?;
            }
        }
        if !day_first && let Some(width) = f.day {
            emit(Piece::Literal(separator))?;
            emit(Piece::Day(width))?;
            separator = if numeric { "/" } else { ", " };
        }
        if !iso && let Some(width) = f.year {
            emit(Piece::Literal(separator))?;
            emit(Piece::Year(width))?;
        }
        if let Some(width) = f.era {
            emit(Piece::Literal(" "))?;
            emit(Piece::Era(width))?;
        }
        if iso && let Some(width) = f.weekday {
            emit(Piece::Literal(", "))?;
            emit(Piece::Weekday(width))?;
        }
        Ok(())
    }

    fn year_first(self, mut emit: impl FnMut(Piece) -> fmt::Result) -> fmt::Result {
        let f = self.fields;
        let numeric = matches!(f.month, Some(Month::Numeric | Month::Two))
            && (f.year.is_some() || f.day.is_some());
        if self.language == Language::Korean {
            let mut separator = "";
            if let Some(width) = f.era {
                emit(Piece::Era(width))?;
                separator = " ";
            }
            if let Some(width) = f.year {
                emit(Piece::Literal(separator))?;
                emit(Piece::Year(width))?;
                emit(Piece::Literal(if numeric { "." } else { "년" }))?;
                separator = " ";
            }
            if let Some(width) = f.month_width(self.language, self.calendar) {
                emit(Piece::Literal(separator))?;
                emit(Piece::Month(width))?;
                if matches!(width, Month::Numeric | Month::Two) {
                    emit(Piece::Literal(if numeric { "." } else { "월" }))?;
                }
                separator = " ";
            }
            if let Some(width) = f.day {
                emit(Piece::Literal(separator))?;
                emit(Piece::Day(width))?;
                emit(Piece::Literal(if numeric { "." } else { "일" }))?;
                separator = " ";
            }
            if let Some(width) = f.weekday {
                emit(Piece::Literal(separator))?;
                emit(Piece::Weekday(width))?;
            }
            return Ok(());
        }
        if let Some(width) = f.era {
            emit(Piece::Era(width))?;
        }
        if let Some(width) = f.year {
            emit(Piece::Year(width))?;
            if !numeric {
                emit(Piece::Literal("年"))?;
            }
        }
        if let Some(width) = f.month_width(self.language, self.calendar) {
            if numeric && f.year.is_some() {
                emit(Piece::Literal("/"))?;
            }
            emit(Piece::Month(width))?;
            if !numeric && matches!(width, Month::Numeric | Month::Two) {
                emit(Piece::Literal("月"))?;
            }
        }
        if let Some(width) = f.day {
            if numeric {
                emit(Piece::Literal("/"))?;
            }
            emit(Piece::Day(width))?;
            if !numeric {
                emit(Piece::Literal("日"))?;
            }
        }
        if let Some(width) = f.weekday {
            let enclosed = self.language == Language::Japanese
                && width != Name::Long
                && (f.day.is_some() || f.month.is_some() || f.year.is_some());
            if enclosed {
                emit(Piece::Literal("("))?;
            }
            emit(Piece::Weekday(width))?;
            if enclosed {
                emit(Piece::Literal(")"))?;
            }
        }
        Ok(())
    }
}

pub const fn connector(settings: Settings) -> &'static str {
    let long = matches!(settings.date_style, Some(Style::Full | Style::Long));
    match settings.language {
        Language::Japanese | Language::Chinese | Language::Korean => " ",
        Language::Italian if long => " alle ore ",
        Language::Hindi if long => " को ",
        Language::German | Language::AustrianGerman if long => " um ",
        Language::French if long => " à ",
        Language::Arabic | Language::EgyptianArabic if long => " في ",
        Language::Arabic | Language::EgyptianArabic => "، ",
        Language::English if long => " at ",
        Language::Hindi
        | Language::Italian
        | Language::English
        | Language::German
        | Language::AustrianGerman
        | Language::French => ", ",
    }
}

/// Suffix of a standalone hour, retained when a labelled second is appended.
pub const fn hour_unit(settings: Settings, fields: Fields) -> &'static str {
    match settings.language {
        Language::Japanese => "時",
        Language::Chinese => "时",
        Language::Korean => "시",
        Language::German | Language::AustrianGerman
            if !settings.hour_cycle.is_twelve_hour() || fields.day_period.is_some() =>
        {
            " Uhr"
        }
        Language::French if !settings.hour_cycle.is_twelve_hour() => " h",
        Language::English
        | Language::German
        | Language::AustrianGerman
        | Language::French
        | Language::Arabic
        | Language::Hindi
        | Language::Italian
        | Language::EgyptianArabic => "",
    }
}

/// A missing minute requires an explicit label before the second.
pub const fn second_label(language: Language) -> &'static str {
    match language {
        Language::German | Language::AustrianGerman => " (Sekunde: ",
        Language::French => " (seconde: ",
        Language::Arabic | Language::EgyptianArabic => " (الثواني: ",
        Language::Chinese | Language::Japanese => " (秒: ",
        Language::English => " (second: ",
        Language::Italian => " (secondo: ",
        Language::Hindi => " (सेकंड: ",
        Language::Korean => " (초: ",
    }
}

pub const fn decimal(settings: Settings) -> &'static str {
    let default = match settings.language {
        Language::German | Language::AustrianGerman | Language::French | Language::Italian => ",",
        Language::English
        | Language::Japanese
        | Language::Chinese
        | Language::Arabic
        | Language::Hindi
        | Language::Korean
        | Language::EgyptianArabic => ".",
    };
    settings.numbering_system.decimal(default)
}
