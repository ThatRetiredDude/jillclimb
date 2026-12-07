//! Exact spelling lookup for enumerated Intl options and installed locales.

#![forbid(unsafe_code)]
#![no_std]

/// Compare against each fixed spelling without copying the guest string.
/// The same name is used when reporting the selected option.
pub fn exact<T>(units: &[u16], choices: &'static [T], name: impl Fn(T) -> &'static str) -> Option<T>
where
    T: Copy,
{
    for &choice in choices {
        let spelling = name(choice);
        if units.iter().copied().eq(spelling.encode_utf16()) {
            return Some(choice);
        }
    }
    None
}
