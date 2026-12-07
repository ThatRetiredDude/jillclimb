//! Simple decimal digit mappings of ECMA-402 Table 30.
#![no_std]
#![forbid(unsafe_code)]

use core::iter::Copied;
use core::slice::Iter;
use core::str;

macro_rules! systems {
    ($($(#[$attr:meta])? $id:ident, $name:literal, $zero:literal;)+) => {
        const NAMES: &[&str] = &[$($name,)+];
        const SYSTEMS: &[System] = &[$(System::$id,)+];

        #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
        pub enum System { $($(#[$attr])? $id,)+ }

        impl System {
            pub const fn name(self) -> &'static str {
                match self { $(Self::$id => $name,)+ }
            }

            /// Retained numbering-system extension for the English locale.
            pub const fn locale(self) -> &'static str {
                match self { $(Self::$id => concat!("en-u-nu-", $name),)+ }
            }

            const fn zero(self) -> u32 {
                match self { $(Self::$id => $zero,)+ }
            }
        }
    };
}

systems! {
    Adlm, "adlm", 0x1e950;
    Ahom, "ahom", 0x11730;
    Arab, "arab", 0x0660;
    Arabext, "arabext", 0x06f0;
    Bali, "bali", 0x1b50;
    Beng, "beng", 0x09e6;
    Bhks, "bhks", 0x11c50;
    Brah, "brah", 0x11066;
    Cakm, "cakm", 0x11136;
    Cham, "cham", 0xaa50;
    Deva, "deva", 0x0966;
    Diak, "diak", 0x11950;
    Fullwide, "fullwide", 0xff10;
    Gara, "gara", 0x10d40;
    Gong, "gong", 0x11da0;
    Gonm, "gonm", 0x11d50;
    Gujr, "gujr", 0x0ae6;
    Gukh, "gukh", 0x16130;
    Guru, "guru", 0x0a66;
    Hanidec, "hanidec", 0x3007;
    Hmng, "hmng", 0x16b50;
    Hmnp, "hmnp", 0x1e140;
    Java, "java", 0xa9d0;
    Kali, "kali", 0xa900;
    Kawi, "kawi", 0x11f50;
    Khmr, "khmr", 0x17e0;
    Knda, "knda", 0x0ce6;
    Krai, "krai", 0x16d70;
    Lana, "lana", 0x1a80;
    Lanatham, "lanatham", 0x1a90;
    Laoo, "laoo", 0x0ed0;
    #[default] Latn, "latn", 0x0030;
    Lepc, "lepc", 0x1c40;
    Limb, "limb", 0x1946;
    Mathbold, "mathbold", 0x1d7ce;
    Mathdbl, "mathdbl", 0x1d7d8;
    Mathmono, "mathmono", 0x1d7f6;
    Mathsanb, "mathsanb", 0x1d7ec;
    Mathsans, "mathsans", 0x1d7e2;
    Mlym, "mlym", 0x0d66;
    Modi, "modi", 0x11650;
    Mong, "mong", 0x1810;
    Mroo, "mroo", 0x16a60;
    Mtei, "mtei", 0xabf0;
    Mymr, "mymr", 0x1040;
    Mymrepka, "mymrepka", 0x116da;
    Mymrpao, "mymrpao", 0x116d0;
    Mymrshan, "mymrshan", 0x1090;
    Mymrtlng, "mymrtlng", 0xa9f0;
    Nagm, "nagm", 0x1e4f0;
    Newa, "newa", 0x11450;
    Nkoo, "nkoo", 0x07c0;
    Olck, "olck", 0x1c50;
    Onao, "onao", 0x1e5f1;
    Orya, "orya", 0x0b66;
    Osma, "osma", 0x104a0;
    Outlined, "outlined", 0x1ccf0;
    Rohg, "rohg", 0x10d30;
    Saur, "saur", 0xa8d0;
    Segment, "segment", 0x1fbf0;
    Shrd, "shrd", 0x111d0;
    Sind, "sind", 0x112f0;
    Sinh, "sinh", 0x0de6;
    Sora, "sora", 0x110f0;
    Sund, "sund", 0x1bb0;
    Sunu, "sunu", 0x11bf0;
    Takr, "takr", 0x116c0;
    Talu, "talu", 0x19d0;
    Tamldec, "tamldec", 0x0be6;
    Telu, "telu", 0x0c66;
    Thai, "thai", 0x0e50;
    Tibt, "tibt", 0x0f20;
    Tirh, "tirh", 0x114d0;
    Tnsa, "tnsa", 0x16ac0;
    Tols, "tols", 0x11de0;
    Vaii, "vaii", 0xa620;
    Wara, "wara", 0x118e0;
    Wcho, "wcho", 0x1e2f0;
}

impl System {
    /// Every supported identifier consists of a single Unicode type subtag.
    pub const WIDTH: usize = 8;

    /// Look up a supported identifier after validating the Unicode type.
    pub fn parse(name: &[u16]) -> Option<Self> {
        let mut buffer = [0; Self::WIDTH];
        let lower = buffer.get_mut(..name.len())?;
        for (byte, &unit) in lower.iter_mut().zip(name) {
            *byte = u8::try_from(unit).ok()?.to_ascii_lowercase();
        }
        let name = str::from_utf8(lower).ok()?;
        SYSTEMS.get(NAMES.binary_search(&name).ok()?).copied()
    }

    /// CLDR's Arabic digit sets override the locale's decimal mark.
    pub const fn decimal(self, default: &'static str) -> &'static str {
        if matches!(self, Self::Arab | Self::Arabext) {
            "٫"
        } else {
            default
        }
    }

    /// The Han decimal mapping is the only non-contiguous digit range.
    pub fn digit(self, value: u8) -> Option<char> {
        if value > 9 {
            return None;
        }
        if self == Self::Hanidec {
            return ['〇', '一', '二', '三', '四', '五', '六', '七', '八', '九']
                .get(usize::from(value))
                .copied();
        }
        char::from_u32(self.zero().checked_add(u32::from(value))?)
    }

    /// Translate a bounded field of ASCII digits into caller-owned UTF-8
    /// scratch. Discard scratch on failure. Each digit needs at most 4 bytes.
    pub fn write<'a>(self, digits: &[u8], output: &'a mut [u8]) -> Option<&'a str> {
        let mut end = 0_usize;
        for &byte in digits {
            let digit = self.digit(byte.checked_sub(b'0')?)?;
            let mut utf8 = [0; 4];
            let bytes = digit.encode_utf8(&mut utf8).as_bytes();
            let start = end;
            end = end.checked_add(bytes.len())?;
            output.get_mut(start..end)?.copy_from_slice(bytes);
        }
        str::from_utf8(output.get(..end)?).ok()
    }
}

/// Supported identifiers in lexicographic order.
pub fn available() -> Copied<Iter<'static, &'static str>> {
    NAMES.iter().copied()
}
