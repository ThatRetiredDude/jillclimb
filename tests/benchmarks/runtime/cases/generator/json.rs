//! Fixture bytes preserve property order, including inside nested replies.
//! Use serde for typed values and escaping. Compose heterogeneous objects
//! from already encoded values so their keys never pass through a sorted map.

use std::borrow::Borrow;
use std::fmt;

use serde::Serialize;

#[derive(Clone)]
pub struct Json(String);

impl Json {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub fn value(v: impl Serialize) -> Json {
    Json(serde_json::to_string(&v).expect("fixture must serialize"))
}

pub fn object<K, V>(fields: impl IntoIterator<Item = (K, V)>) -> Json
where
    K: AsRef<str>,
    V: Borrow<Json>,
{
    let mut s = String::from("{");
    for (i, (key, v)) in fields.into_iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(value(key.as_ref()).as_str());
        s.push(':');
        s.push_str(v.borrow().as_str());
    }
    s.push('}');
    Json(s)
}

pub fn array(values: impl IntoIterator<Item = impl Borrow<Json>>) -> Json {
    let mut s = String::from("[");
    for (i, v) in values.into_iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(v.borrow().as_str());
    }
    s.push(']');
    Json(s)
}
