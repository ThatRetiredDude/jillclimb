#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::sync::Mutex;

use jillclimb_policy::{Budget, Fault, Host, Limit, Policy, Resource};
use jillclimb_uint8_codec::{Alphabet, Decode, Encode, LastChunk};

const LOOSE: Decode = Decode::Base64(Alphabet::Standard, LastChunk::Loose);
const STRICT: Decode = Decode::Base64(Alphabet::Standard, LastChunk::Strict);
const STOP: Decode = Decode::Base64(Alphabet::Standard, LastChunk::StopBeforePartial);

#[derive(Default)]
struct Local(Mutex<Option<usize>>);

impl Host for Local {
    type Error = Infallible;

    fn cancelled(&self) -> bool {
        let mut countdown = self.0.lock().unwrap();
        if let Some(left) = *countdown {
            *countdown = Some(left.saturating_sub(1));
            left == 0
        } else {
            false
        }
    }
}

fn decode(op: Decode, input: &str, capacity: usize, read: usize, expected: &[u8], invalid: bool) {
    let units: Vec<_> = input.encode_utf16().collect();
    let mut budget = Budget::new(&Policy::default());
    let host = Local::default();
    let decoded = op.measure(&host, &mut budget, &units, capacity).unwrap();
    assert_eq!(
        (decoded.read(), decoded.written(), decoded.invalid()),
        (read, expected.len(), invalid),
        "{op:?}: {input:?} into {capacity}"
    );
    let mut bytes = vec![0xff; decoded.written()];
    decoded.write(&host, &mut budget, &mut bytes).unwrap();
    assert_eq!(bytes, expected);
}

fn encode(op: Encode, bytes: &[u8]) -> String {
    let mut units = vec![0xffff; op.size(bytes.len()).unwrap()];
    op.write(
        &Local::default(),
        &mut Budget::new(&Policy::default()),
        bytes,
        &mut units,
    )
    .unwrap();
    String::from_utf16(&units).unwrap()
}

/// RFC 4648 vectors cover every final group width with and without padding.
#[test]
fn standard_vectors() {
    for (plain, encoded) in [
        ("", ""),
        ("f", "Zg=="),
        ("fo", "Zm8="),
        ("foo", "Zm9v"),
        ("foob", "Zm9vYg=="),
        ("fooba", "Zm9vYmE="),
        ("foobar", "Zm9vYmFy"),
    ] {
        let bytes = plain.as_bytes();
        for omit_padding in [false, true] {
            let encoder = Encode::Base64 {
                alphabet: Alphabet::Standard,
                omit_padding,
            };
            let text = if omit_padding {
                encoded.trim_end_matches('=')
            } else {
                encoded
            };
            assert_eq!(encode(encoder, bytes), text);
            decode(LOOSE, text, bytes.len(), text.len(), bytes, false);
        }
    }
}

/// Strict mode rejects unused nonzero bits. Stop mode waits on incomplete
/// input but accepts those bits in complete padded input.
#[test]
fn partial_groups_and_strict_bits() {
    for (s, bytes) in [("Zh==", &b"f"[..]), ("Zm9=", &b"fo"[..])] {
        decode(STRICT, s, 3, 0, &[], true);
        for op in [LOOSE, STOP] {
            decode(op, s, 3, 4, bytes, false);
        }
    }
    for suffix in ["Z", "Zg", "Zm8", "Zg="] {
        let input = format!("Zm9v {suffix}\t");
        decode(STOP, &input, 6, 4, b"foo", false);
        decode(STRICT, &input, 6, 4, b"foo", true);
    }
    for input in ["Z", "Zg="] {
        decode(LOOSE, input, 3, 0, &[], true);
    }
    for op in [LOOSE, STRICT, STOP] {
        for input in ["=", "Z=", "Zg=X", "Zg===", "Zg== Z", "Zm8=="] {
            decode(op, input, 4, 0, &[], true);
        }
        let input = "\tZ\ng\x0c=\r= ";
        decode(op, input, 1, input.len(), b"f", false);
    }
}

/// A full target stops immediately. An undersized target checks the first
/// excess digit of the next group but never commits that group.
#[test]
fn trailing_whitespace_and_limits() {
    decode(LOOSE, "?", 0, 0, &[], false);
    decode(LOOSE, " Zm9v  ", 3, 5, b"foo", false);
    decode(LOOSE, " Zm9v  ", 4, 7, b"foo", false);
    decode(LOOSE, "Zm9v?", 3, 4, b"foo", false);
    decode(LOOSE, "Zm9v Zg?", 4, 4, b"foo", true);
    decode(LOOSE, "Zm9v ZgX?", 4, 4, b"foo", false);
    decode(LOOSE, "Zm9v ZgX?", 5, 4, b"foo", true);
    decode(LOOSE, "Zm9v ZgXX?", 5, 4, b"foo", false);
    decode(LOOSE, " \t ", 1, 3, &[], false);
    decode(LOOSE, "Zg== ", 1, 5, b"f", false);
    decode(LOOSE, "Zg==?", 1, 0, &[], true);
}

/// Hex checks parity first. Reaching the byte limit masks even-length
/// malformed tails without accepting signs, separators or whitespace.
#[test]
fn hex_prefixes() {
    decode(Decode::Hex, "aF01XX", 3, 4, &[0xaf, 1], true);
    decode(Decode::Hex, "aF01XX", 2, 4, &[0xaf, 1], false);
    decode(Decode::Hex, "aF01X", 2, 0, &[], true);
    decode(Decode::Hex, "X", 0, 0, &[], true);
    decode(Decode::Hex, "XX", 0, 0, &[], false);
    for input in ["+1", " 1", "1 ", "0x", "Ａ1"] {
        decode(Decode::Hex, input, 1, 0, &[], true);
    }
    assert_eq!(encode(Encode::Hex, &[0, 0x1a, 0xbf, 0xff]), "001abfff");
}

/// Standard and URL alphabets reject each other's special characters.
#[test]
fn alphabet_and_code_units() {
    let url = Decode::Base64(Alphabet::Url, LastChunk::Strict);
    let bytes = [0xfb, 0xff];
    assert_eq!(
        encode(
            Encode::Base64 {
                alphabet: Alphabet::Url,
                omit_padding: false
            },
            &bytes
        ),
        "-_8="
    );
    decode(url, "-_8=", 2, 4, &bytes, false);
    decode(STRICT, "+/8=", 2, 4, &bytes, false);
    decode(url, "+/8=", 2, 0, &[], true);
    decode(STRICT, "-_8=", 2, 0, &[], true);
    for unit in [0, 0x0b, 0xa0, 0x141, 0xd800, 0xffff] {
        for codec in [Decode::Hex, LOOSE, url] {
            let input = [0x41, unit];
            let result = codec
                .measure(
                    &Local::default(),
                    &mut Budget::new(&Policy::default()),
                    &input,
                    1,
                )
                .unwrap();
            assert!(result.invalid());
            assert_eq!(result.written(), 0);
        }
    }
}

/// Every byte value round-trips in all three positions and the final groups.
#[test]
fn all_bytes() {
    let data: Vec<u8> = (0..=255).cycle().take(770).collect();
    for len in 768..=770 {
        let bytes = &data[..len];
        let hex = encode(Encode::Hex, bytes);
        decode(Decode::Hex, &hex, len, hex.len(), bytes, false);
        for alphabet in [Alphabet::Standard, Alphabet::Url] {
            for omit_padding in [true, false] {
                let text = encode(
                    Encode::Base64 {
                        alphabet,
                        omit_padding,
                    },
                    bytes,
                );
                decode(
                    Decode::Base64(alphabet, LastChunk::Loose),
                    &text,
                    len,
                    text.len(),
                    bytes,
                    false,
                );
            }
        }
    }
}

/// Lookahead consumes fuel and polls cancellation inside whitespace runs.
#[test]
fn fuel_and_cancellation() {
    let host = Local::default();
    let input = b"AA   A".map(u16::from);
    for mut policy in [Policy::default(), Policy::permissive()] {
        for allowance in [0, 5, 6] {
            policy.set(Resource::Fuel, Limit::Finite(allowance));
            let mut budget = Budget::new(&policy);
            let result = LOOSE.measure(&host, &mut budget, &input, 1);
            if allowance < 6 {
                assert_eq!(result.unwrap_err(), Fault::Exhausted(Resource::Fuel));
            } else {
                assert_eq!(result.unwrap().read(), 0);
            }
        }
    }
    *host.0.lock().unwrap() = Some(3);
    assert_eq!(
        LOOSE
            .measure(&host, &mut Budget::new(&Policy::permissive()), &input, 1)
            .unwrap_err(),
        Fault::Cancelled
    );
}

/// Representation and exact output capacities are enforced outside guest
/// `SyntaxError` handling.
#[test]
fn storage_bounds() {
    let host = Local::default();
    let mut budget = Budget::new(&Policy::permissive());
    for encoder in [
        Encode::Hex,
        Encode::Base64 {
            alphabet: Alphabet::Url,
            omit_padding: true,
        },
    ] {
        assert_eq!(encoder.size(usize::MAX), None);
        for size in [1, 3] {
            assert_eq!(
                encoder.write(&host, &mut budget, &[0], &mut vec![0; size]),
                Err(Fault::Capacity)
            );
        }
    }
    let plan = LOOSE.measure(&host, &mut budget, &[65, 65], 1).unwrap();
    assert_eq!(
        plan.write(&host, &mut budget, &mut []),
        Err(Fault::Capacity)
    );
}

/// Exercise extraction/replay under every capacity, both alphabets and
/// interleaved invalid characters, controls, padding and unpaired surrogates.
#[test]
fn seeded_prefix_replay() {
    let host = Local::default();
    let mut b = Budget::new(&Policy::permissive());
    let chars = [
        0x61, 0x31, 0x62, 0x2f, 0x5f, 0x2b, 0x2d, 0x46, 0x3d, 9, 0x20, 0x0c, 0x0b, 0xd800, 0x012b,
    ];
    let mut seed = 0x614c_e247_u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        usize::try_from(seed).unwrap()
    };
    for _ in 0..3000 {
        let mut x: Vec<_> = (0..next() % 12)
            .map(|_| chars[next() % chars.len()])
            .collect();
        if next() % 2 == 0 {
            x.splice(..0, "0000".encode_utf16());
        }
        for mode in [
            Decode::Hex,
            LOOSE,
            STRICT,
            STOP,
            Decode::Base64(Alphabet::Url, LastChunk::Loose),
            Decode::Base64(Alphabet::Url, LastChunk::Strict),
            Decode::Base64(Alphabet::Url, LastChunk::StopBeforePartial),
        ] {
            let unlimited = mode.measure(&host, &mut b, &x, usize::MAX).unwrap();
            let invalid = unlimited.invalid();
            let read = unlimited.read();
            let mut expected = vec![0; unlimited.written()];
            unlimited.write(&host, &mut b, &mut expected).unwrap();
            for cap in 0..10 {
                let got = mode.measure(&host, &mut b, &x, cap).unwrap();
                assert!(!got.invalid() || invalid);
                assert!(got.read() <= read);
                assert!(got.written() <= cap);
                let mut bytes = vec![0xff; got.written()];
                got.write(&host, &mut b, &mut bytes).unwrap();
                assert!(expected.starts_with(&bytes));
            }
        }
    }
}

/// The single-pass decoder accepts only a complete input and exact destination.
#[test]
fn complete_input() {
    let host = Local::default();
    let mut budget = Budget::new(&Policy::default());
    for (codec, spelling, size) in [
        (Decode::Hex, "12", 0),
        (Decode::Hex, "12", 2),
        (Decode::Hex, "12xz", 1),
        (STOP, "YWJjYQ", 3),
    ] {
        let units: Vec<_> = spelling.encode_utf16().collect();
        let mut out = vec![0; size];
        assert!(
            codec
                .decode_exact(&host, &mut budget, &units, &mut out)
                .is_err()
        );
    }
}
