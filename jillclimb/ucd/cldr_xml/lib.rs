//! Read literal CLDR attributes and selected text in build-time generators.

#![forbid(unsafe_code)]

/// A selected element in a pinned LDML file.
#[derive(Clone, Copy)]
pub struct Element<'a> {
    attributes: &'a str,
    body: &'a str,
}

impl<'a> Element<'a> {
    pub fn attr(self, key: &str) -> Option<&'a str> {
        attribute(self.attributes, key)
    }

    pub const fn body(self) -> &'a str {
        self.body
    }

    /// Decode a plain English label. External entities are never processed.
    ///
    /// # Panics
    /// Aborts generation on empty text, markup or unexpected escapes.
    pub fn text(self) -> String {
        assert!(!self.body.is_empty() && !self.body.contains('<'));
        assert!(!self.body.replace("&amp;", "").contains('&'));
        self.body.replace("&amp;", "&")
    }

    /// Return one text child with the requested attribute value.
    ///
    /// # Panics
    /// Aborts generation if several children match or the text is malformed.
    pub fn field(self, name: &str, key: &str, value: Option<&str>) -> Option<String> {
        let mut matches = select(self.body, name).filter(|entry| entry.attr(key) == value);
        let found = matches.next()?;
        assert!(matches.next().is_none());
        Some(found.text())
    }
}

/// Remove comments before selecting element bodies.
///
/// # Panics
/// Aborts generation on unterminated comments.
pub fn without_comments(mut xml: &str) -> String {
    let mut result = String::new();
    while let Some((before, comment)) = xml.split_once("<!--") {
        result.push_str(before);
        xml = comment.split_once("-->").unwrap().1;
    }
    result.push_str(xml);
    result
}

/// Read named elements of a comment-free document. Selected LDML elements
/// must not nest within another element of the same name.
///
/// # Panics
/// Aborts generation on unterminated elements.
pub fn select<'a>(mut xml: &'a str, name: &str) -> impl Iterator<Item = Element<'a>> + use<'a> {
    let prefix = format!("<{name}");
    let end = format!("</{name}>");
    std::iter::from_fn(move || {
        loop {
            let (_, rest) = xml.split_once(&prefix)?;
            xml = rest;
            if !rest.starts_with([' ', '>', '/']) {
                continue;
            }
            let (attributes, rest) = rest.split_once('>').unwrap();
            let (body, tail) = if attributes.ends_with('/') {
                ("", rest)
            } else {
                rest.split_once(&end).unwrap()
            };
            xml = tail;
            return Some(Element { attributes, body });
        }
    })
}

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
