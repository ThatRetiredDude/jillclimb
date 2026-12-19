//@ check-pass
use jillclimb_temporal_source::{Settings, Source, Target};
pub fn convert(text: &[u16], settings: Settings) {
    if let Ok(Some(src)) = Source::parse(text, Target::Instant, |_| Ok::<_, ()>(())) {
        let _ = src.finish(settings);
    }
}
