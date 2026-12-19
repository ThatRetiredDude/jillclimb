//! Observable locale and digit-option reads through the public API.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb::{CompileOptions, ErrorKind, ExecutionError, Policy, Realm, Value, compile};
use jillclimb_host::{Local, run};

fn expect_true(source: &str) {
    let program = run(compile(
        &Local,
        source,
        CompileOptions::default(),
        &Policy::default(),
    ))
    .unwrap();
    for policy in [Policy::default(), Policy::permissive()] {
        let realm = Realm::new(&Local, &policy);
        assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
    }
}

/// Constructors resolve canonical aliases and the longest available
/// regional prefix. Matching and filtering keep only relevant extensions.
#[test]
fn renderer_locales() {
    expect_true(include_str!("guest_cases/renderer_locales.js"));
}

/// Only a different, supported digit option supersedes the locale extension.
/// A malformed type aborts construction before reading later options.
#[test]
fn digit_overrides() {
    expect_true(include_str!("guest_cases/digit_overrides.js"));
}

/// Sharing regional pattern data must preserve each resolved locale name
/// across the four formatters that use number and list patterns.
#[test]
fn inherited_patterns() {
    expect_true(include_str!("guest_cases/inherited_patterns.js"));
}

/// Compact coefficients, range endpoints and currency names use the
/// same cardinal forms, including distinct Polish teens and fractions.
#[test]
fn polish_forms() {
    expect_true(include_str!("guest_cases/polish_forms.js"));
}

/// An alias for Latin Serbian must select its own writing system. The
/// rounded fractional digits can select any of the three month forms.
#[test]
fn serbian_scripts() {
    expect_true(include_str!("guest_cases/serbian_scripts.js"));
}

/// Combined precision picks between significant and fraction rounding
/// separately for each input. Spanish grouping starts later under auto.
#[test]
fn combined_precision() {
    expect_true(include_str!("guest_cases/combined_precision.js"));
}

/// `SetNumberFormatDigitOptions` uses equal default fraction bounds for an
/// increment of two. Explicit incompatible bounds stop before `compactDisplay`.
#[test]
fn increment_validation_order() {
    expect_true(include_str!("guest_cases/increment_validation_order.js"));
}

/// An increment greater than one changes the maximum fraction default to
/// the minimum. Decimal and currency styles have different minima.
#[test]
fn default_increment_scale() {
    expect_true(include_str!("guest_cases/default_increment_scale.js"));
}

/// South Sudan inherits Arabic text but selects different digits and
/// currency symbols. A supported number-system option overrides the tag.
#[test]
fn arabic_regions() {
    expect_true(include_str!("guest_cases/arabic_regions.js"));
}

/// Explicit and implicit signs can straddle different direction marks.
/// Consecutive marks occupy a single literal part, including parentheses.
#[test]
fn arabic_affixes() {
    expect_true(include_str!("guest_cases/arabic_affixes.js"));
}

/// ECMA-402 requires a numeral in a `NumberFormat` pattern.
/// A relative-time phrase can express the rounded count in words alone.
#[test]
fn arabic_counts() {
    expect_true(include_str!("guest_cases/arabic_counts.js"));
}

/// Turkish percent patterns put the sign before the symbol and digits.
/// Only numbering systems with an independent pattern override that order.
#[test]
fn turkish_percent() {
    expect_true(include_str!("guest_cases/turkish_percent.js"));
}

/// Regional matching and numbering-system overrides agree across the
/// numeric renderers. Plural selection uses its own locale and option set.
#[test]
fn regional_numbering_options() {
    expect_true(include_str!("guest_cases/regional_numbering_options.js"));
}

/// Deferred precision values retain their original types and binary64
/// fractions. Inactive bounds cannot trigger conversion or errors.
#[test]
fn delayed_values() {
    expect_true(include_str!("guest_cases/delayed_values.js"));
}

/// Reads, active conversions and error checks must interleave exactly as
/// specified. Inactive fraction limits are still read without coercion.
#[test]
fn option_order() {
    expect_true(include_str!("guest_cases/option_order.js"));
}

/// A locale getter can mutate the list. A later option getter can change
/// properties without replacing previously captured precision values.
#[test]
fn mutation() {
    expect_true(include_str!("guest_cases/mutation.js"));
}

/// Intercepted locale presence and value reads occur once in order.
/// The first matching locale does not suppress later observable reads.
#[test]
fn intercepted_lists_and_options() {
    expect_true(include_str!("guest_cases/intercepted_lists_and_options.js"));
}

/// A failed presence trap, invalid locale or revoked option proxy
/// stops before the next read and preserves the original thrown value.
#[test]
fn intercepted_errors() {
    expect_true(include_str!("guest_cases/intercepted_errors.js"));
}

/// A primitive option receiver is boxed only for observable getters.
/// Mutations of the first getter's receiver reach subsequent getters.
#[test]
fn inherited_options() {
    expect_true(include_str!("guest_cases/inherited_options.js"));
}

/// The intrinsic locale formatter reads the original Number slot and
/// observes locale and digit hooks even after replacement of Intl methods.
#[test]
fn locale_string() {
    expect_true(include_str!("guest_cases/locale_string.js"));
}

/// A boxed integer keeps its exact value across option hooks.
/// Prototype inheritance alone does not confer the `BigInt` brand.
#[test]
fn integer_locale_string() {
    expect_true(include_str!("guest_cases/integer_locale_string.js"));
}

/// An exact integer multiple of the rounding increment keeps every
/// digit even beyond 34 decimal places after scaling by a hundred.
#[test]
fn integer_percent_grid() {
    expect_true(include_str!("guest_cases/integer_percent_grid.js"));
}

/// ECMA-402 `ToIntlMathematicalValue` maps underflow to signed zero.
/// `ComputeExponent` rounds a positive magnitude. The final rounding
/// uses the original signed decimal scaled by the chosen power of ten.
#[test]
fn notation_rounds_original_signed_input() {
    expect_true(include_str!(
        "guest_cases/notation_rounds_original_signed_input.js"
    ));
}

/// Nested formatting callbacks must preserve exact integers and consume
/// only the explicitly metered guest continuations as depth grows.
#[test]
fn nested_integer_arguments() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let source = include_str!("guest_cases/nested_integer_arguments.js");
            let program = run(compile(
                &Local,
                source,
                CompileOptions::default(),
                &Policy::default(),
            ))
            .unwrap();
            let mut policy = Policy::permissive();
            policy.set(jillclimb::Resource::Frames, jillclimb::Limit::Finite(240));
            let realm = Realm::new(&Local, &policy);
            assert!(matches!(
                run(realm.execute(&program)),
                Err(ExecutionError::Fault(jillclimb::Fault::Exhausted(
                    jillclimb::Resource::Frames
                )))
            ));
            policy.set(jillclimb::Resource::Frames, jillclimb::Limit::Finite(241));
            let realm = Realm::new(&Local, &policy);
            assert_eq!(run(realm.execute(&program)).unwrap(), Value::Boolean(true));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Integers preserve magnitudes beyond Number overflow. Text and parts
/// handle mixed ranges, formatting aliases and supplementary digits.
#[test]
fn integer_ranges() {
    expect_true(include_str!("guest_cases/integer_ranges.js"));
}

/// Unknown currency names retain their canonical code. A narrow symbol
/// applies to exact scaled integers and special values as well.
#[test]
fn currency_fallback() {
    expect_true(include_str!("guest_cases/currency_fallback.js"));
}

/// Identical infinite endpoints share one approximation while signed
/// infinities remain distinct. Nonfinite unit counts select the other form.
#[test]
fn infinite_ranges() {
    expect_true(include_str!("guest_cases/infinite_ranges.js"));
}

/// Negative sign display uses the rounded value. The selected Arabic digit
/// system also determines the directional marks on signs and exponents.
#[test]
fn localized_signs_after_rounding() {
    expect_true(include_str!(
        "guest_cases/localized_signs_after_rounding.js"
    ));
}

/// A shared currency affix includes its sign and spacing. Parts and text
/// must agree and distinguish mixed signs, even with accounting parentheses.
#[test]
fn currency_ranges() {
    expect_true(include_str!("guest_cases/currency_ranges.js"));
}

/// Compact width and accounting signs compose independently. Each
/// scaled endpoint keeps its own sign, scale and enclosing parentheses.
#[test]
fn scaled_currency_ranges() {
    expect_true(include_str!("guest_cases/scaled_currency_ranges.js"));
}

/// Sharing a separated percent suffix never loses the sign of an endpoint.
/// Equal rounded displays still return one approximation.
#[test]
fn signed_percent_ranges() {
    expect_true(include_str!("guest_cases/signed_percent_ranges.js"));
}

/// Scaling precedes rounding. A carry preserves two compact percent
/// digits unless an explicit digit or trailing-zero option takes precedence.
#[test]
fn percent_scale_carries() {
    expect_true(include_str!("guest_cases/percent_scale_carries.js"));
}

/// Measurement names follow the locale's plural range rule. Compact
/// scales stay with both endpoints so their magnitudes remain distinct.
#[test]
fn named_ranges() {
    expect_true(include_str!("guest_cases/named_ranges.js"));
}

/// A directional mark can make a bare sign longer than one code point.
/// Sharing that sign would equate two ranges with opposite end signs.
#[test]
fn range_polarity() {
    expect_true(include_str!("guest_cases/range_polarity.js"));
}

/// Receiver validation takes precedence over locale access. For a valid
/// receiver, even NaN, locale and option exceptions remain observable.
#[test]
fn locale_receiver() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let evaluate = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    evaluate(include_str!("guest_cases/locale_receiver.js")).unwrap();
    let Err(ExecutionError::Exception(reason)) =
        evaluate(include_str!("guest_cases/locale_receiver_2.js"))
    else {
        panic!()
    };
    assert_eq!(realm.error_kind(reason).unwrap(), Some(ErrorKind::Type));
    for source in [
        include_str!("guest_cases/locale_receiver_3.js"),
        include_str!("guest_cases/locale_receiver_4.js"),
    ] {
        assert!(matches!(
            evaluate(source),
            Err(ExecutionError::Exception(thrown)) if thrown.raw() == Value::Boolean(false)
        ));
    }
}

/// Range identity depends on the visible precision and sign. Equal
/// displays share all parts, even across different numeric types.
#[test]
fn range_identity() {
    expect_true(include_str!("guest_cases/range_identity.js"));
}

/// Exponents with two supplementary digits retain both UTF-16 pairs.
#[test]
fn scientific_supplementary_digits() {
    expect_true(include_str!(
        "guest_cases/scientific_supplementary_digits.js"
    ));
}

/// A coercion result of undefined is a supplied value. Throws survive
/// unchanged, and a foreign exception cannot mask a prior range error.
#[test]
fn option_errors() {
    let policy = Policy::default();
    let realm = Realm::new(&Local, &policy);
    let evaluate = |source: &str| {
        let program = run(compile(&Local, source, CompileOptions::default(), &policy)).unwrap();
        run(realm.execute(&program))
    };
    evaluate(include_str!("guest_cases/option_errors.js")).unwrap();
    for key in [
        "localeMatcher",
        "style",
        "minimumIntegerDigits",
        "maximumFractionDigits",
        "useGrouping",
    ] {
        let source = format!(include_str!("guest_cases/option_errors.js.in"), key = key);
        let Err(ExecutionError::Exception(reason)) = evaluate(&source) else {
            panic!("{key}")
        };
        assert_eq!(realm.error_kind(reason).unwrap(), Some(ErrorKind::Range));
    }
    evaluate(include_str!("guest_cases/option_errors_2.js")).unwrap();
    let Err(ExecutionError::Exception(reason)) =
        evaluate(include_str!("guest_cases/option_errors_3.js"))
    else {
        panic!()
    };
    assert_eq!(realm.error_kind(reason).unwrap(), Some(ErrorKind::Range));
    assert!(matches!(
        evaluate(include_str!("guest_cases/option_errors_4.js")),
        Err(ExecutionError::Exception(thrown)) if thrown.raw() == Value::Boolean(true)
    ));
}

/// Floor can carry a negative compact coefficient across a plural pattern
/// boundary. Equal displays still form a single approximate range.
#[test]
fn compact_signed_carry() {
    expect_true(include_str!("guest_cases/compact_signed_carry.js"));
}
