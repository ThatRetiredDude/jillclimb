//! Compute the expected matches from the descriptions before the guest runs.

use crate::generator::{Catalogs, Cell, value};

const LAST_MATCHES: usize = 5;

pub(super) fn inputs(catalogs: &Catalogs) -> Vec<Cell> {
    catalogs
        .iter()
        .map(|(size, bindings)| {
            let mut hits = Vec::new();
            for binding in bindings {
                let description = binding.description.to_ascii_lowercase();
                if ["stock", "inventory", "pickup"]
                    .iter()
                    .any(|word| description.contains(word))
                {
                    hits.push(&binding.name);
                }
            }
            let last = &hits[hits.len().saturating_sub(LAST_MATCHES)..];
            let answer = value((size, hits.len(), last));
            Cell::new(format!("scan-{size}"), []).expect_text(answer.as_str())
        })
        .collect()
}
