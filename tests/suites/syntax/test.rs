#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_syntax::{Id, Span};

/// Byte ranges must be ordered and lie on UTF-8 boundaries.
#[test]
fn spans() {
    assert_eq!(Span { start: 1, end: 3 }.text("aλ"), Some("λ"));
    assert_eq!(Span { start: 1, end: 2 }.text("aλ"), None);
    assert_eq!(Span { start: 3, end: 1 }.text("aλ"), None);
    assert_eq!(
        Span {
            start: 1,
            end: u32::MAX
        }
        .text("aλ"),
        None
    );
}

/// The first node can be linked and no out-of-range index wraps to it.
#[test]
fn links() {
    assert_eq!(Id::new(0).map(Id::index), Some(0));
    assert_eq!(Id::new(usize::MAX), None);
    assert_eq!(size_of::<Option<Id>>(), size_of::<u32>());
}
