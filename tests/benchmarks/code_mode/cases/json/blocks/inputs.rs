//! Compare a single base64 string, maps and arrays of the same encoded size.

use anyhow::Result;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rand_mt::Mt;

use crate::generator::{Json, array, object, value};

const KIB: usize = 1_024;
const MIB: usize = KIB * KIB;
const SMALL_BLOCK: usize = 64;
const STREAM_SEED: u32 = 132_519;
const QUARTET: usize = 4;

pub(super) fn inputs(publish: &mut impl FnMut(&str, Json) -> Result<()>) -> Result<()> {
    for (label, size) in [
        ("256kib", 256 * KIB),
        ("1mib", MIB),
        ("4mib", 4 * MIB),
        ("8mib", 8 * MIB),
        ("32mib", 32 * MIB),
    ] {
        let data = stream(size);
        let image = object([
            ("data", value(&data)),
            ("mimeType", value("image/jpeg")),
            ("type", value("image")),
        ]);
        publish(
            &format!("base64-{label}"),
            object([("content", array([image]))]),
        )?;
        if size > 8 * MIB {
            continue;
        }
        let small = pieces(&data, size, SMALL_BLOCK);
        publish(&format!("map-64b-{label}"), map(&small))?;
        if size > 4 * MIB {
            continue;
        }
        publish(&format!("map-1kib-{label}"), map(&pieces(&data, size, KIB)))?;
        publish(
            &format!("rows-same-key-{label}"),
            rows(&small, |_| "k0000000"),
        )?;
        publish(
            &format!("rows-unique-keys-{label}"),
            rows(&small, |i| format!("k{i:07}")),
        )?;
    }
    Ok(())
}

fn stream(size: usize) -> String {
    let overhead = r#"{"content":[{"data":"","mimeType":"image/jpeg","type":"image"}]}"#.len();
    let mut bytes = vec![0; (size - overhead) / QUARTET * 3 - 1];
    let mut mt = Mt::new_with_key([STREAM_SEED + u32::try_from(size).unwrap()]);
    // The pinned stream takes the high bytes of a final partial word.
    let word = size_of::<u32>();
    let whole = bytes.len() / word * word;
    let (words, tail) = bytes.split_at_mut(whole);
    mt.fill_bytes(words);
    tail.copy_from_slice(&mt.next_u32().to_le_bytes()[word - tail.len()..]);
    STANDARD.encode(bytes)
}

fn pieces(data: &str, size: usize, stride: usize) -> Vec<String> {
    let count = size / stride;
    let width = stride - r#""k000000000":"","#.len();
    let mut pieces: Vec<_> = (0..count - 1)
        .map(|i| data[i * width..(i + 1) * width].to_owned())
        .collect();
    // Shorten the last piece to fit the wrapper (no trailing comma).
    // Keep the padded quartet from the end of the stream.
    let overhead = r#"{"blocks":{}}"#.len() - 1;
    let mut last = data[(count - 1) * width..count * width - overhead - QUARTET].to_owned();
    last.push_str(&data[data.len() - QUARTET..]);
    pieces.push(last);
    pieces
}

fn map(pieces: &[String]) -> Json {
    let entries = pieces
        .iter()
        .enumerate()
        .map(|(i, piece)| (format!("k{i:09}"), value(piece)));
    object([("blocks", object(entries))])
}

fn rows<K>(pieces: &[String], key: impl Fn(usize) -> K) -> Json
where
    K: AsRef<str>,
{
    let rows: Vec<_> = pieces
        .iter()
        .enumerate()
        .map(|(i, piece)| object([(key(i).as_ref(), value(piece))]))
        .collect();
    object([("blocks", array(rows))])
}
