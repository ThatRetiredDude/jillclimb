//! Resolved options for deterministic collation.

#![no_std]

use core::fmt::{self, Write};

// Use one spelling and one stable snapshot tag per choice.
macro_rules! choices {
    ($name:ident { $($tag:literal $variant:ident $text:literal;)+ }) => {
        impl $name {
            pub fn parse(units: &[u16]) -> Option<Self> {
                jillclimb_intl_choice::exact(units, &[$(Self::$variant,)+], Self::name)
            }

            pub const fn name(self) -> &'static str {
                match self { $(Self::$variant => $text,)+ }
            }

            pub const fn tag(self) -> u8 {
                match self { $(Self::$variant => $tag,)+ }
            }

            pub const fn from_tag(tag: u8) -> Option<Self> {
                match tag { $($tag => Some(Self::$variant),)+ _ => None }
            }
        }
    };
}

// Keep the canonical inventory sorted while preserving the two existing
// snapshot tags for each specialization (explicit option, then keyword).
macro_rules! collations {
    ($($sort:literal $keyword:literal $variant:ident $text:literal;)+) => {
        impl Collation {
            const NAMES: &[&str] = &[$($text,)+];
            const ALL: &[Self] = &[$(Self::$variant,)+];

            pub const fn name(self) -> &'static str {
                match self { $(Self::$variant => $text,)+ }
            }
        }

        impl Usage {
            pub const fn tag(self) -> u8 {
                match self {
                    Self::Sort => 0,
                    Self::Search => 1,
                    $(Self::SortBy(Collation::$variant) => $sort,
                      Self::Locale(Collation::$variant) => $keyword,)+
                }
            }

            pub const fn from_tag(tag: u8) -> Option<Self> {
                match tag {
                    0 => Some(Self::Sort),
                    1 => Some(Self::Search),
                    $($sort => Some(Self::SortBy(Collation::$variant)),
                      $keyword => Some(Self::Locale(Collation::$variant)),)+
                    _ => None,
                }
            }
        }
    };
}

/// Canonical sort specializations in lexicographic order.
pub const COLLATIONS: &[&str] = Collation::NAMES;
const ROOT_COLLATIONS: &[&str] = &[Collation::Emoji.name(), Collation::Eor.name()];
const CHINESE: &[&str] = &[
    Collation::Emoji.name(),
    Collation::Eor.name(),
    Collation::Pinyin.name(),
    Collation::Stroke.name(),
    Collation::Unihan.name(),
    Collation::Zhuyin.name(),
];
const UNIHAN: &[&str] = &[
    Collation::Emoji.name(),
    Collation::Eor.name(),
    Collation::Unihan.name(),
];
const KOREAN: &[&str] = &[
    Collation::Emoji.name(),
    Collation::Eor.name(),
    Collation::Jamo.name(),
    Collation::Unihan.name(),
];
const COMPAT: &[&str] = &[
    Collation::Compat.name(),
    Collation::Emoji.name(),
    Collation::Eor.name(),
];
const DICTIONARY: &[&str] = &[
    Collation::Dictionary.name(),
    Collation::Emoji.name(),
    Collation::Eor.name(),
];
const PHONETIC: &[&str] = &[
    Collation::Emoji.name(),
    Collation::Eor.name(),
    Collation::Phonetic.name(),
];
const PHONEBOOK: &[&str] = &[
    Collation::Emoji.name(),
    Collation::Eor.name(),
    Collation::Phonebook.name(),
];
const TRADITIONAL: &[&str] = &[
    Collation::Emoji.name(),
    Collation::Eor.name(),
    Collation::Traditional.name(),
];

/// Keywords from the selected locale remain in its spelling only when the
/// corresponding settings were not overridden. Derive their values from
/// the effective settings so snapshots cannot encode contradictory options.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Options {
    pub settings: Settings,
    pub retain_case_first: bool,
    pub retain_numeric: bool,
}

impl Options {
    pub const LOCALE_WIDTH: usize = "zh-Hant-u-co-stroke-kf-upper-kn-false".len();

    /// Select sort or search locale data before reading explicit options.
    /// A supported Unicode case keyword takes precedence over either default.
    pub fn select(&mut self, order: Order) {
        self.settings.order = order;
        let sort = order.usage() != Usage::Search;
        self.settings.ignore_punctuation = sort && order.locale() == Locale::Thai;
        if !self.retain_case_first {
            self.settings.case_first =
                if sort && matches!(order.locale(), Locale::Danish | Locale::Maltese) {
                    CaseFirst::Upper
                } else {
                    CaseFirst::False
                };
        }
    }

    pub fn write_locale(self, output: &mut impl Write) -> fmt::Result {
        output.write_str(self.settings.order.locale.name())?;
        if let Usage::Locale(collation) = self.settings.order.usage {
            output.write_str("-u-co-")?;
            output.write_str(collation.name())?;
        } else if self.retain_case_first || self.retain_numeric {
            output.write_str("-u")?;
        }
        if self.retain_case_first {
            output.write_str("-kf-")?;
            output.write_str(self.settings.case_first.name())?;
        }
        if self.retain_numeric {
            output.write_str(if self.settings.numeric {
                "-kn"
            } else {
                "-kn-false"
            })?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Settings {
    pub order: Order,
    pub sensitivity: Sensitivity,
    pub ignore_punctuation: bool,
    pub numeric: bool,
    pub case_first: CaseFirst,
}

/// Locale and usage travel together so a restored or newly created
/// Collator can only select a specialization installed in that locale.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Order {
    locale: Locale,
    usage: Usage,
}

impl Order {
    pub const fn sort(locale: Locale) -> Self {
        Self {
            locale,
            usage: Usage::Sort,
        }
    }

    pub const fn search(locale: Locale) -> Self {
        Self {
            locale,
            usage: Usage::Search,
        }
    }

    pub fn new(locale: Locale, usage: Usage) -> Option<Self> {
        if let Usage::SortBy(order) | Usage::Locale(order) = usage
            && !locale.collations().contains(&order.name())
        {
            return None;
        }
        Some(Self { locale, usage })
    }

    /// Local rules precede any inherited root search and default mappings.
    pub fn tailoring(self) -> Option<Tailoring> {
        let search = self.usage == Usage::Search;
        match self.usage {
            Usage::Sort | Usage::Search => match self.locale {
                Locale::German => search.then_some(Tailoring::PHONEBOOK),
                Locale::Thai => (!search).then_some(Tailoring::THAI),
                Locale::Spanish => Some(Tailoring::SPANISH),
                Locale::Swedish => Some(Tailoring::SWEDISH),
                Locale::Turkish => Some(Tailoring::TURKISH),
                Locale::Japanese => (!search).then_some(Tailoring::JAPANESE),
                Locale::Lingala => (!search).then_some(Tailoring::LINGALA),
                Locale::Sinhala => (!search).then_some(Tailoring::SINHALA),
                Locale::Arabic => (!search).then_some(Tailoring::ARABIC),
                Locale::Korean if search => Some(Tailoring::KOREAN_SEARCH),
                Locale::Korean => Some(Tailoring::KOREAN),
                Locale::Chinese => (!search).then_some(Tailoring::PINYIN),
                Locale::TraditionalChinese | Locale::Taiwan | Locale::HongKong | Locale::Macao => {
                    (!search).then_some(Tailoring::STROKE)
                }
                Locale::Danish => Some(Tailoring::DANISH),
                Locale::Maltese => (!search).then_some(Tailoring::MALTESE),
                Locale::Finnish => Some(Tailoring::FINNISH),
                Locale::Norwegian | Locale::Bokmal | Locale::Nynorsk => Some(Tailoring::NORWEGIAN),
                Locale::English | Locale::French | Locale::Italian => None,
            },
            Usage::SortBy(ordering) | Usage::Locale(ordering) => Some(match ordering {
                Collation::Emoji => Tailoring::EMOJI,
                Collation::Eor => Tailoring::EOR,
                Collation::Phonetic => Tailoring::PHONETIC,
                Collation::Dictionary => Tailoring::DICTIONARY,
                Collation::Compat => Tailoring::COMPAT,
                Collation::Pinyin => Tailoring::PINYIN,
                Collation::Stroke => Tailoring::STROKE,
                Collation::Unihan => Tailoring::UNIHAN,
                Collation::Jamo => Tailoring::JAMO,
                Collation::Zhuyin => Tailoring::ZHUYIN,
                Collation::Phonebook => Tailoring::PHONEBOOK,
                Collation::Traditional if self.locale == Locale::Spanish => {
                    Tailoring::TRADITIONAL_SPANISH
                }
                Collation::Traditional if self.locale == Locale::Finnish => {
                    Tailoring::TRADITIONAL_FINNISH
                }
                Collation::Traditional => Tailoring::TRADITIONAL_SWEDISH,
            }),
        }
    }

    pub const fn locale(self) -> Locale {
        self.locale
    }

    pub const fn usage(self) -> Usage {
        self.usage
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Locale {
    #[default]
    English,
    German,
    Thai,
    Spanish,
    French,
    Italian,
    Swedish,
    Turkish,
    Japanese,
    Lingala,
    Sinhala,
    Arabic,
    Korean,
    Chinese,
    TraditionalChinese,
    Taiwan,
    HongKong,
    Macao,
    Danish,
    Maltese,
    Finnish,
    Norwegian,
    Bokmal,
    Nynorsk,
}

impl Locale {
    pub const fn collations(self) -> &'static [&'static str] {
        match self {
            Self::English
            | Self::Thai
            | Self::French
            | Self::Italian
            | Self::Turkish
            | Self::Danish
            | Self::Maltese
            | Self::Norwegian
            | Self::Bokmal
            | Self::Nynorsk => ROOT_COLLATIONS,
            Self::Japanese => UNIHAN,
            Self::Korean => KOREAN,
            Self::German => PHONEBOOK,
            Self::Lingala => PHONETIC,
            Self::Sinhala => DICTIONARY,
            Self::Arabic => COMPAT,
            Self::Chinese
            | Self::TraditionalChinese
            | Self::Taiwan
            | Self::HongKong
            | Self::Macao => CHINESE,
            Self::Spanish | Self::Swedish | Self::Finnish => TRADITIONAL,
        }
    }
}

choices!(Locale {
    0 English "en";
    1 German "de";
    2 Thai "th";
    3 Spanish "es";
    4 French "fr";
    5 Italian "it";
    6 Swedish "sv";
    7 Turkish "tr";
    8 Japanese "ja";
    9 Lingala "ln";
    10 Sinhala "si";
    11 Arabic "ar";
    12 Korean "ko";
    13 Chinese "zh";
    14 TraditionalChinese "zh-Hant";
    15 Taiwan "zh-TW";
    16 HongKong "zh-HK";
    17 Macao "zh-MO";
    18 Danish "da";
    19 Maltese "mt";
    20 Finnish "fi";
    21 Norwegian "no";
    22 Bokmal "nb";
    23 Nynorsk "nn";
});

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Usage {
    #[default]
    Sort,
    Search,
    /// Sort specialization chosen by an explicit option.
    SortBy(Collation),
    /// Sort specialization retained from a Unicode locale extension.
    Locale(Collation),
}

impl Usage {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Search => "search",
            Self::Sort | Self::SortBy(_) | Self::Locale(_) => "sort",
        }
    }

    pub const fn collation(self) -> &'static str {
        match self {
            Self::Sort | Self::Search => "default",
            Self::SortBy(order) | Self::Locale(order) => order.name(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Collation {
    Emoji,
    Eor,
    Phonebook,
    Traditional,
    Phonetic,
    Dictionary,
    Compat,
    Pinyin,
    Stroke,
    Zhuyin,
    Unihan,
    Jamo,
}

collations! {
    14 15 Compat "compat";
    12 13 Dictionary "dict";
    2 4 Emoji "emoji";
    3 5 Eor "eor";
    6 7 Phonebook "phonebk";
    10 11 Phonetic "phonetic";
    16 17 Pinyin "pinyin";
    24 25 Jamo "searchjl";
    18 19 Stroke "stroke";
    8 9 Traditional "trad";
    22 23 Unihan "unihan";
    20 21 Zhuyin "zhuyin";
}

impl Collation {
    pub fn parse(units: &[u16]) -> Option<Self> {
        // CanonicalizeUValue lowercases ASCII before matching.
        for &order in Self::ALL {
            let lower = units.iter().map(|&unit| {
                if (0x41..=0x5a).contains(&unit) {
                    unit | 0x20
                } else {
                    unit
                }
            });
            if lower.eq(order.name().encode_utf16()) {
                return Some(order);
            }
        }
        None
    }
}

/// Internal root identifiers shared by the CLDR table builder and reader.
/// The builder keeps all ordinary trie edges below the smallest root.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Tailoring(u16);

impl Tailoring {
    pub const ROOT: Self = Self(u16::MAX);
    pub const SEARCH: Self = Self(u16::MAX - 1);
    pub const EMOJI: Self = Self(u16::MAX - 2);
    pub const EOR: Self = Self(u16::MAX - 3);
    pub const PHONEBOOK: Self = Self(u16::MAX - 4);
    pub const THAI: Self = Self(u16::MAX - 5);
    pub const SPANISH: Self = Self(u16::MAX - 6);
    pub const TRADITIONAL_SPANISH: Self = Self(u16::MAX - 7);
    pub const SWEDISH: Self = Self(u16::MAX - 8);
    pub const TRADITIONAL_SWEDISH: Self = Self(u16::MAX - 9);
    pub const TURKISH: Self = Self(u16::MAX - 10);
    pub const JAPANESE: Self = Self(u16::MAX - 11);
    pub const LINGALA: Self = Self(u16::MAX - 12);
    pub const PHONETIC: Self = Self(u16::MAX - 13);
    pub const SINHALA: Self = Self(u16::MAX - 14);
    pub const DICTIONARY: Self = Self(u16::MAX - 15);
    pub const ARABIC: Self = Self(u16::MAX - 16);
    pub const COMPAT: Self = Self(u16::MAX - 17);
    pub const KOREAN: Self = Self(u16::MAX - 18);
    pub const KOREAN_SEARCH: Self = Self(u16::MAX - 19);
    pub const CHINESE_TONES: Self = Self(u16::MAX - 20);
    pub const PINYIN: Self = Self(u16::MAX - 21);
    pub const STROKE: Self = Self(u16::MAX - 22);
    pub const ZHUYIN: Self = Self(u16::MAX - 23);
    pub const UNIHAN: Self = Self(u16::MAX - 24);
    pub const JAMO: Self = Self(u16::MAX - 25);
    pub const DANISH: Self = Self(u16::MAX - 26);
    pub const MALTESE: Self = Self(u16::MAX - 27);
    pub const FINNISH: Self = Self(u16::MAX - 28);
    pub const TRADITIONAL_FINNISH: Self = Self(u16::MAX - 29);
    pub const NORWEGIAN: Self = Self(u16::MAX - 30);
    pub const CLDR: Self = Self(u16::MAX - 31);

    pub const fn root(self) -> u16 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Sensitivity {
    Base,
    Accent,
    Case,
    #[default]
    Variant,
}

choices!(Sensitivity {
    0 Base "base";
    1 Accent "accent";
    2 Case "case";
    3 Variant "variant";
});

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CaseFirst {
    #[default]
    False,
    Lower,
    Upper,
}

choices!(CaseFirst {
    0 False "false";
    1 Lower "lower";
    2 Upper "upper";
});
