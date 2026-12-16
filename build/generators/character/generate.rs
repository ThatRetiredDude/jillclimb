//! Coalesce consecutive ranges of the two lexical identifier properties.

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io;

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let source = fs::read_to_string(
        args.next()
            .expect("missing path to DerivedCoreProperties.txt"),
    )?;
    for property in ["ID_Start", "ID_Continue"] {
        let mut ranges = Vec::<(u32, u32)>::new();
        for line in source.lines() {
            let record = line.split('#').next().unwrap();
            let Some((points, name)) = record.split_once(';') else {
                continue;
            };
            if name.trim() != property {
                continue;
            }
            let points = points.trim();
            let (first, last) = points.split_once("..").unwrap_or((points, points));
            let first = u32::from_str_radix(first, 16).unwrap();
            let last = u32::from_str_radix(last, 16).unwrap();
            assert!(first <= last && last <= u32::from(char::MAX));
            assert!(last < 0xd800 || first > 0xdfff);
            if let Some((_, previous)) = ranges.last_mut() {
                assert!(*previous < first);
                if *previous + 1 == first {
                    *previous = last;
                    continue;
                }
            }
            ranges.push((first, last));
        }
        assert!(!ranges.is_empty());
        let mut out = Vec::new();
        for (first, last) in ranges {
            out.extend(first.to_le_bytes());
            out.extend((last + 1).to_le_bytes());
        }
        fs::write(args.next().expect("missing output path"), out)?;
    }
    Ok(())
}
