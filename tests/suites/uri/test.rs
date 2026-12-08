#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_uri::Operation::{
    DecodeUri, DecodeUriComponent, EncodeUri, EncodeUriComponent, Escape, Unescape,
};
use jillclimb_uri::{Malformed, Operation};

fn transform(operation: Operation, input: &[u16]) -> Result<Vec<u16>, Malformed> {
    let mut transform = operation.transform(input);
    let mut output = Vec::new();
    for _ in 0..=input.len() {
        match transform.next_chunk() {
            Ok(Some(chunk)) => {
                assert!((1..=12).contains(&chunk.len()));
                output.extend_from_slice(chunk);
            }
            Ok(None) => {
                assert_eq!(transform.next_chunk(), Ok(None));
                return Ok(output);
            }
            Err(error) => {
                assert_eq!(transform.next_chunk(), Ok(None));
                return Err(error);
            }
        }
    }
    panic!("transform failed to consume input");
}

fn units(input: &str) -> Vec<u16> {
    input.encode_utf16().collect()
}

fn check(operation: Operation, input: &str, expected: &str) {
    assert_eq!(
        transform(operation, &units(input)).unwrap(),
        units(expected)
    );
}

/// Whole-URI decoding preserves both reserved punctuation and escape case.
/// Component and legacy functions have different unescaped alphabets.
#[test]
fn ascii_sets() {
    let marks = "ABCabc012_-.!~*'()";
    for op in [EncodeUri, EncodeUriComponent] {
        check(op, marks, marks);
        check(op, " %[]{}", "%20%25%5B%5D%7B%7D");
    }
    let reserved = ";/?:@&=+$,#";
    let encoded = "%3B%2F%3F%3A%40%26%3D%2B%24%2C%23";
    check(EncodeUri, reserved, reserved);
    check(EncodeUriComponent, reserved, encoded);
    check(DecodeUriComponent, &encoded.to_lowercase(), reserved);
    check(DecodeUri, encoded, encoded);
    check(DecodeUri, "%3b%2F%2c+%25ff", "%3b%2F%2c+%ff");
    check(Escape, "AZaz09_@*+-./!~'()", "AZaz09_@*+-./%21%7E%27%28%29");
    check(DecodeUriComponent, "+%2520", "+%20");
}

/// UTF-8 length transitions, valid U+FFFD and the maximum scalar round-trip.
#[test]
fn scalar_boundaries() {
    let text = "\0\u{7F}\u{80}\u{7FF}\u{800}\u{FFFD}\u{FFFF}\u{10000}\u{10FFFF}";
    let bytes = "%00%7F%C2%80%DF%BF%E0%A0%80%EF%BF%BD%EF%BF%BF%F0%90%80%80%F4%8F%BF%BF";
    for (encode, decode) in [
        (EncodeUri, DecodeUri),
        (EncodeUriComponent, DecodeUriComponent),
    ] {
        check(encode, text, bytes);
        check(decode, &bytes.to_lowercase(), text);
        check(encode, "", "");
        check(decode, "", "");
    }
}

/// URI encoding rejects unpaired surrogates. Decoding copies literal units.
#[test]
fn unpaired_surrogates() {
    for input in [
        &[0xd800][..],
        &[0xdc00],
        &[0x41, 0xdbff, 0x42],
        &[0xdbff, 0xd800, 0xdc00],
    ] {
        for op in [EncodeUri, EncodeUriComponent] {
            assert_eq!(transform(op, input), Err(Malformed));
        }
        for op in [DecodeUri, DecodeUriComponent] {
            assert_eq!(transform(op, input).unwrap(), input);
        }
    }
}

/// Partial escapes, overlong UTF-8, encoded surrogates, bad continuations
/// and out-of-range scalars fail without replacing bytes or scanning on.
#[test]
fn malformed_escapes() {
    for input in [
        "%",
        "ok%3",
        "%G0tail",
        "%u002F",
        "%ＦＦ",
        "%80",
        "%C0%80",
        "%C1%BF",
        "%C2",
        "%C2A",
        "%C2%7F",
        "%E0%9F%BF",
        "%E2%88",
        "%ED%A0%80",
        "%ED%BF%BF",
        "%F0%8F%BF%BF",
        "%F0%90%80",
        "%F4%90%80%80",
        "%F5%80%80%80",
        "%FF",
    ] {
        for op in [DecodeUri, DecodeUriComponent] {
            assert_eq!(transform(op, &units(input)), Err(Malformed), "{input}");
        }
    }
}

/// Legacy escapes operate per code unit. Malformed escapes advance by one,
/// allowing a valid escape immediately after a malformed percent sign.
#[test]
fn legacy_escapes() {
    let input = [0xff, 0x100, 0xd800, 0xdc00, 0xdfff];
    assert_eq!(
        transform(Escape, &input).unwrap(),
        units("%FF%u0100%uD800%uDC00%uDFFF")
    );
    assert_eq!(
        transform(Unescape, &units("%ff%u0100%ud800%udc00%udfff")).unwrap(),
        input
    );
    check(
        Unescape,
        "%%41%u%42%07%U0025%u000%ＦＦ%",
        "%A%uB\u{7}%U0025%u000%ＦＦ%",
    );
    check(Unescape, "%u002541", "%41");
    check(Escape, "", "");
    check(Unescape, "", "");
}

/// Malformed input stays out of the diagnostic and its error chain.
#[test]
fn diagnostic_omits_input() {
    let error = transform(DecodeUri, &units("private?q=%80")).unwrap_err();
    assert_eq!(error, Malformed);
    assert_eq!(error.to_string(), "malformed URI sequence");
    assert!(std::error::Error::source(&error).is_none());
}
