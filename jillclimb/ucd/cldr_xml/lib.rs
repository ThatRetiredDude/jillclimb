//! Read literal CLDR attributes in build-time generators.

#![forbid(unsafe_code)]

/// Scan literal start tags in a pinned CLDR data file. Skip commented-out
/// rules and leave external entities and DTDs unprocessed.
///
/// # Panics
/// Aborts generation on unterminated comments or tags.
pub fn elements(mut xml: &str) -> impl Iterator<Item = (&str, &str)> {
    std::iter::from_fn(move || {
        loop {
            let (_, start) = xml.split_once('<')?;
            if start.starts_with("!--") {
                xml = start.split_once("-->").unwrap().1;
                continue;
            }
            let (tag, rest) = start.split_once('>').unwrap();
            xml = rest;
            if let Some(parts) = tag.split_once(char::is_whitespace) {
                return Some(parts);
            }
        }
    })
}

/// Read a literal double-quoted attribute.
///
/// # Panics
/// Aborts generation on unterminated attributes.
pub fn attribute<'a>(mut attrs: &'a str, key: &str) -> Option<&'a str> {
    while let Some((name, value)) = attrs.split_once("=\"") {
        let (text, rest) = value.split_once('"').unwrap();
        if name.trim() == key {
            return Some(text);
        }
        attrs = rest;
    }
    None
}
