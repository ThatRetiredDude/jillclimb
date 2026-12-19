//! Intl.Locale validation and observable option order.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_compile_fail::check;

/// A partially read locale cannot skip its remaining property getters.
#[test]
fn only_completed_settings_can_render() {
    check(
        include_str!("clients_cases/only_completed_settings_can_render.pass.rs"),
        include_str!("clients_cases/only_completed_settings_can_render.fail.rs"),
    );
}

/// A callback cannot replace the retained receiver or bypass its own conversion.
#[test]
fn callbacks_keep_their_settings() {
    check(
        include_str!("clients_cases/callbacks_keep_their_settings.pass.rs"),
        include_str!("clients_cases/callbacks_keep_their_settings.fail.rs"),
    );
    check(
        include_str!("clients_cases/callbacks_keep_their_settings.pass.rs"),
        include_str!("clients_cases/callbacks_keep_their_settings_2.fail.rs"),
    );
}

/// The borrowed cursor cannot commit an invented value or advance twice.
#[test]
fn each_cursor_advances_once() {
    check(
        include_str!("clients_cases/each_cursor_advances_once.pass.rs"),
        include_str!("clients_cases/each_cursor_advances_once.fail.rs"),
    );
    check(
        include_str!("clients_cases/each_cursor_advances_once.pass.rs"),
        include_str!("clients_cases/each_cursor_advances_once_2.fail.rs"),
    );
}

/// The receiving heap stays borrowed until the fresh Locale commits once.
#[test]
fn locale_publication_consumes_the_batch() {
    check(
        include_str!("clients_cases/locale_publication_consumes_the_batch.pass.rs"),
        include_str!("clients_cases/locale_publication_consumes_the_batch.fail.rs"),
    );
    check(
        include_str!("clients_cases/locale_publication_consumes_the_batch.pass.rs"),
        include_str!("clients_cases/locale_publication_consumes_the_batch_2.fail.rs"),
    );
}
