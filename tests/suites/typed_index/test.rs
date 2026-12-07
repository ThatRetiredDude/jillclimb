#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_typed_index::{Index, classify};

fn key(name: &str) -> Option<Index> {
    classify::<()>(&name.encode_utf16().collect::<Vec<_>>()).unwrap()
}

/// Element candidates extend beyond the ordinary Array index range.
#[test]
fn element_candidates() {
    for index in [
        0,
        1,
        4_294_967_294,
        4_294_967_295,
        4_294_967_296,
        9_007_199_254_740_991,
    ] {
        assert_eq!(key(&index.to_string()), Some(Index::At(index)));
    }
}

/// Impossible element positions must still suppress prototype traversal.
#[test]
fn non_element_numeric_keys() {
    for name in [
        "-0",
        "-1",
        "1.5",
        "NaN",
        "Infinity",
        "-Infinity",
        "9007199254740992",
        "9007199254740994",
        "1e+21",
        "100000000000000000000",
        "-0.0000012345678901234567",
        "5e-324",
        "1e-7",
        "0.000001",
    ] {
        assert_eq!(key(name), Some(Index::Invalid), "{name}");
    }
}

/// Alternative spellings, rounded inputs and arbitrary UTF-16 are ordinary names.
#[test]
fn ordinary_keys() {
    for name in [
        "",
        "00",
        "+0",
        "0.0",
        "-0.0",
        "0x1",
        "01",
        " 0",
        "0\0",
        "+Infinity",
        "nan",
        "1e0",
        "9007199254740993",
        "1e21",
        "1e+20",
        "0.0000001",
        "1e-6",
        "4e-324",
        "00000000000000000000000001",
        "１",
        "length",
    ] {
        assert_eq!(key(name), None, "{name}");
    }
    assert_eq!(classify::<()>(&[0xd800]).unwrap(), None);
}
