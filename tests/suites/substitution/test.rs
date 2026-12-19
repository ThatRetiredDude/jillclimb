#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;
use std::fmt::Write;

use jillclimb_substitution::{Piece, Reference, Template};

fn render(text: &str, captures: usize, named: bool) -> String {
    let text = text.encode_utf16().collect::<Vec<_>>();
    let mut scan = Template::new(captures, named);
    let mut output = String::new();
    while let Some(piece) = scan.next(&text, || Ok::<_, Infallible>(())).unwrap() {
        match piece {
            Piece::Text(range) => output.push_str(&String::from_utf16(&text[range]).unwrap()),
            Piece::Prefix => output.push('L'),
            Piece::Match => output.push('M'),
            Piece::Suffix => output.push('R'),
            Piece::Capture(Reference::Numbered(n)) => write!(output, "[{}]", n.ordinal()).unwrap(),
            Piece::Capture(Reference::Named(range)) => {
                write!(output, "({})", String::from_utf16(&text[range]).unwrap()).unwrap()
            }
        }
    }
    output
}

/// Only explicit reference syntax consumes the dollar sign.
#[test]
fn primitive_replacement() {
    assert_eq!(render("$$$`$&$'$1$<x>$", 0, false), "$LMR$1$<x>$");
    assert_eq!(render("$$& $<a$&> $🪺 $＄", 0, false), "$& $<aM> $🪺 $＄");
    assert_eq!(render("", 0, false), "");
}

/// Numeric references consume at most two ASCII digits, and retry a single
/// digit when the two-digit group is absent. Zero alone never names a group.
#[test]
fn numbers() {
    assert_eq!(
        render("$0 $00 $01 $12 $09 $30 $١", 2, true),
        "$0 $00 [1] [1]2 $09 $30 $١"
    );
    assert_eq!(render("$123 $12 $99", 12, false), "[12]3 [12] [9]9");
    assert_eq!(render("$99 $100 $001", 100, false), "[99] [10]0 $001");
    assert_eq!(render("$99 $01", usize::MAX, false), "[99] [1]");
}

/// All named lookups are reported in order, including duplicates and empty
/// names. A malformed or disabled reference leaves nested dollar syntax live.
#[test]
fn names() {
    assert_eq!(render("$<x>$<>$<x>$<a$&>", 0, true), "(x)()(x)(a$&)");
    assert_eq!(render("$<x$<$1$&", 1, true), "$<x$<[1]M");
    assert_eq!(render("$<$&>", 2, false), "$<M>");
    let input = [0xd800, 0x24, 0x3c, 0xdc00, 0x3e, 0xdfff];
    let mut scan = Template::new(0, true);
    for expected in [
        Piece::Text(0..1),
        Piece::Capture(Reference::Named(3..4)),
        Piece::Text(5..6),
    ] {
        assert_eq!(
            scan.next(&input, || Ok::<(), ()>(())).unwrap(),
            Some(expected)
        );
    }
}

/// Overlapping unterminated references perform linear metered work.
/// Failure during lookahead returns the caller's error without skipping a piece.
#[test]
fn metered() {
    let input = "$<".repeat(4000).encode_utf16().collect::<Vec<_>>();
    let mut scan = Template::new(0, true);
    let mut remaining = 17_usize;
    let result = scan.next(&input, || {
        remaining = remaining.checked_sub(1).ok_or("cancelled")?;
        Ok(())
    });
    assert_eq!(result, Err("cancelled"));
    let mut steps = 0;
    let mut advance = || {
        steps += 1;
        Ok::<_, Infallible>(())
    };
    assert_eq!(
        scan.next(&input, &mut advance).unwrap(),
        Some(Piece::Text(0..2))
    );
    while scan.next(&input, &mut advance).unwrap().is_some() {}
    assert!(steps <= 2 * input.len());
}

/// Refusal at any step leaves the current piece and named lookups intact.
/// Retrying on the same scanner consumes each piece exactly once.
#[test]
fn retry_interrupted_pieces() {
    #[derive(Debug, PartialEq)]
    struct RefusedAt(usize);

    let input = "a$<foo>xy$&".encode_utf16().collect::<Vec<_>>();
    let mut scan = Template::new(0, true);
    for (expected, cost) in [
        (Piece::Text(0..1), 1),
        (Piece::Capture(Reference::Named(3..6)), 5),
        (Piece::Text(7..9), 2),
        (Piece::Match, 1),
    ] {
        for refuse_at in 1..=cost {
            let mut steps = 0;
            let result = scan.next(&input, || {
                steps += 1;
                if steps == refuse_at {
                    return Err(RefusedAt(steps));
                }
                Ok(())
            });
            assert_eq!(result, Err(RefusedAt(refuse_at)));
            assert_eq!(steps, refuse_at);
        }
        let mut steps = 0;
        let result = scan.next(&input, || {
            steps += 1;
            Ok::<_, Infallible>(())
        });
        assert_eq!(result, Ok(Some(expected)));
        assert_eq!(steps, cost);
    }
    let mut steps = 0;
    let result = scan.next(&input, || {
        steps += 1;
        Err(RefusedAt(steps))
    });
    assert_eq!(result, Ok(None));
    assert_eq!(steps, 0);
}

/// Plain search preserves all zero-group token boundaries and fuel charges,
/// including $00, nested dollar references and unpaired UTF-16 units.
#[test]
fn plain_matches_zero_groups() {
    let mut input: Vec<_> = "$<a$&>$$$'$`$<$00".encode_utf16().collect();
    input.push(0xd800);
    for i in 0..100 {
        input.extend(format!("${i:02}").encode_utf16());
    }
    let mut plain = Template::plain();
    let mut full = Template::new(0, false);
    loop {
        let mut fuel = 0;
        let a = plain
            .next(&input, || {
                fuel += 1;
                Ok::<_, Infallible>(())
            })
            .unwrap();
        let b = full
            .next(&input, || {
                fuel -= 1;
                Ok::<_, Infallible>(())
            })
            .unwrap();
        assert_eq!(fuel, 0);
        let a = a.map(|piece| match piece {
            Piece::Text(range) => Piece::Text(range),
            Piece::Prefix => Piece::Prefix,
            Piece::Match => Piece::Match,
            Piece::Suffix => Piece::Suffix,
            Piece::Capture(never) => match never {},
        });
        assert_eq!(a, b);
        if a.is_none() {
            break;
        }
    }
}
