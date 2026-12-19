#![cfg(test)]
#![forbid(unsafe_code)]

use std::convert::Infallible;
use std::error::Error as StdError;
use std::io;

use jillclimb_normalize::{Error, Form};

fn run(form: Form, input: &[u16]) -> Vec<u16> {
    let step = || Ok::<(), Infallible>(());
    let length = form.length(input, step).unwrap();
    let mut output = vec![0; length];
    assert_eq!(form.write(input, &mut output, step).unwrap(), length);
    output
}

fn check(form: Form, input: &str, expected: &str) {
    let input: Vec<_> = input.encode_utf16().collect();
    let expected: Vec<_> = expected.encode_utf16().collect();
    assert_eq!(run(form, &input), expected);
}

/// Form names are case-sensitive and require an exact UTF-16 match.
#[test]
fn forms() {
    for (name, form) in [
        ("NFC", Form::Nfc),
        ("NFD", Form::Nfd),
        ("NFKC", Form::Nfkc),
        ("NFKD", Form::Nfkd),
    ] {
        assert_eq!(
            Form::parse(&name.encode_utf16().collect::<Vec<_>>()),
            Some(form)
        );
        assert!(run(form, &[]).is_empty());
    }
    for invalid in ["nfc", " NFD", "NFK", "NFKD", "NFC\0", ""] {
        assert_eq!(
            Form::parse(&invalid.encode_utf16().collect::<Vec<_>>()),
            None
        );
    }
}

/// Compatibility mappings apply transitively and canonical exclusions stay decomposed.
#[test]
fn decompositions() {
    check(Form::Nfd, "\u{1fa}\u{1e9b}", "A\u{30a}\u{301}ſ\u{307}");
    check(Form::Nfkd, "\u{1e9b}ﬃ", "s\u{307}ffi");
    check(Form::Nfkc, "\u{1e9b}ﬃ", "\u{1e61}ffi");
    check(Form::Nfc, "\u{1e9b}ﬃ", "\u{1e9b}ﬃ");
    check(
        Form::Nfc,
        "\u{212b}\u{958}\u{344}",
        "Å\u{915}\u{93c}\u{308}\u{301}",
    );
}

/// Retained marks block equal classes. Consumed marks cannot block composition,
/// and a lower-class mark may intervene between composition operands.
#[test]
fn ordering_and_blocking() {
    check(Form::Nfd, "\u{301}\u{323}\u{300}", "\u{323}\u{301}\u{300}");
    check(Form::Nfc, "A\u{30a}\u{301}", "\u{1fa}");
    check(Form::Nfc, "A\u{305}\u{30a}", "A\u{305}\u{30a}");
    check(Form::Nfc, "A\u{30a}\u{327}", "Å\u{327}");
    check(Form::Nfc, "\u{105d2}\u{327}\u{307}", "\u{105c9}\u{327}");
    check(Form::Nfc, "\u{9c7}\u{9be}", "\u{9cb}");
    check(Form::Nfc, "\u{9c7}\u{301}\u{9be}", "\u{9c7}\u{301}\u{9be}");
}

/// Hangul LV and LVT compose only adjacent eligible jamo.
#[test]
fn hangul() {
    check(
        Form::Nfd,
        "\u{ac00}\u{d7a3}",
        "\u{1100}\u{1161}\u{1112}\u{1175}\u{11c2}",
    );
    check(Form::Nfc, "\u{1100}\u{1161}\u{11a8}", "\u{ac01}");
    check(Form::Nfc, "\u{ac00}\u{11a7}", "\u{ac00}\u{11a7}");
    check(
        Form::Nfc,
        "\u{1100}\u{300}\u{1161}",
        "\u{1100}\u{300}\u{1161}",
    );
}

/// Lone surrogates survive normalization, delimit combining sequences and
/// cannot hide an adjacent valid pair.
#[test]
fn surrogates() {
    let input = [
        0xdc00, 0x41, 0xd800, 0x30a, 0xd800, 0xd835, 0xdc00, 0x30a, 0xdfff,
    ];
    assert_eq!(
        run(Form::Nfkc, &input),
        [0xdc00, 0x41, 0xd800, 0x30a, 0xd800, 0xc5, 0xdfff]
    );
}

/// Refuse undersized outputs including half a pair. Spare capacity is untouched.
#[test]
fn output_capacity() {
    let step = || Ok::<(), Infallible>(());
    let input = [0xd800, 0xdc00, 0xc5];
    assert_eq!(Form::Nfd.length(&input, step), Ok(4));
    for capacity in 0..4 {
        let mut buffer = vec![0; capacity];
        assert_eq!(
            Form::Nfd.write(&input, &mut buffer, step),
            Err(Error::Capacity)
        );
    }
    let mut buffer = [0xaaaa; 5];
    assert_eq!(Form::Nfd.write(&input, &mut buffer, step), Ok(4));
    assert_eq!(buffer, [0xd800, 0xdc00, 0x41, 0x30a, 0xaaaa]);
}

/// Charge the same work in both passes and propagate any interruption,
/// including during ordering and expansion. Retrying starts with fresh state.
#[test]
fn interruption() {
    let input = [0x301, 0x327, 0x300, 0x1fa, 0xfb03, 0xd7a3];
    let mut count = 0;
    let length = Form::Nfkc
        .length(&input, || {
            count += 1;
            Ok::<(), Infallible>(())
        })
        .unwrap();
    let mut output = vec![0; length];
    for limit in 0..=count {
        let mut remaining = limit;
        let step = move || {
            if remaining == 0 {
                return Err(limit);
            }
            remaining -= 1;
            Ok(())
        };
        let expected = if limit == count {
            Ok(length)
        } else {
            Err(Error::Step(limit))
        };
        assert_eq!(Form::Nfkc.length(&input, step), expected);
        assert_eq!(Form::Nfkc.write(&input, &mut output, step), expected);
    }
    assert_eq!(output, run(Form::Nfkc, &input));
}

/// Failed work debits keep their typed source private in diagnostics.
/// Storage and representation errors remain distinct local failures.
#[test]
fn error_diagnostics() {
    let error = Form::Nfd
        .length(&[0xe9], || Err(io::Error::other("private")))
        .unwrap_err();
    assert_eq!(error.to_string(), "normalization interrupted");
    assert!(error.source().unwrap().is::<io::Error>());

    let short = Form::Nfd
        .write(&[0xe9], &mut [0], || Ok::<_, Infallible>(()))
        .unwrap_err();
    assert_eq!(short, Error::Capacity);
    assert!(short.to_string().contains("buffer"));
    assert!(short.source().is_none());
    let overflow = Error::<Infallible>::Overflow;
    assert!(overflow.to_string().contains("representation"));
    assert!(overflow.source().is_none());
}

/// A descending run costs linear work for a fixed number of distinct classes.
#[test]
fn adversarial_ordering() {
    let input = [0x301, 0x323, 0x327].repeat(4096);
    let mut output = vec![0; input.len()];
    let mut visits = 0;
    let length = Form::Nfd
        .write(&input, &mut output, || {
            visits += 1;
            Ok::<(), Infallible>(())
        })
        .unwrap();
    assert_eq!(length, input.len());
    assert!(visits <= 1 + 4 * input.len());
    assert_eq!(
        output,
        [vec![0x327; 4096], vec![0x323; 4096], vec![0x301; 4096]].concat()
    );
}

/// Sorting a run must not replay every point for each distinct class.
#[test]
fn mixed_run_visits() {
    let input = [0x0315, 0x0300, 0x0323, 0x0327, 0x0334, 0x0345].repeat(512);
    for form in [Form::Nfc, Form::Nfd] {
        let mut visits = 0;
        let mut output = vec![0; input.len()];
        form.write(&input, &mut output, || {
            visits += 1;
            Ok::<(), Infallible>(())
        })
        .unwrap();
        assert!(visits <= 4 * input.len(), "visited {visits} points");
        assert_eq!(
            output,
            [0x0334, 0x0327, 0x0323, 0x0300, 0x0315, 0x0345]
                .into_iter()
                .flat_map(|mark| std::iter::repeat_n(mark, 512))
                .collect::<Vec<_>>()
        );
    }
}

/// A short buffer still pays the final scatter step before its failed write.
#[test]
fn short_mark_keeps_its_debit() {
    let input = [0x301];
    let mut visits = 0;
    Form::Nfd
        .length(&input, || {
            visits += 1;
            Ok::<_, Infallible>(())
        })
        .unwrap();
    let mut attempted = 0;
    let result = Form::Nfd.write(&input, &mut [], || {
        attempted += 1;
        if attempted == visits { Err(()) } else { Ok(()) }
    });
    assert_eq!(result, Err(Error::Step(())));
    assert_eq!(run(Form::Nfd, &input), input);
}
