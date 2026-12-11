//! Keep matches on unresolved specification questions in the evidence, without
//! crediting them. The upstream comparison and failure list stay independent.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::env;
use std::error::Error;
use std::fs::File;
use std::io::Write;
use std::path::Path;

/// Each reference identifies the rule in question for exact inventory IDs.
pub struct Dispute {
    pub reference: &'static str,
    pub cases: &'static [&'static str],
}

pub struct DisputedMatches {
    references: BTreeMap<&'static str, &'static str>,
    ledger: Option<File>,
}

impl DisputedMatches {
    pub fn new(disputes: &[Dispute]) -> Result<Self, Box<dyn Error>> {
        let mut references = BTreeMap::new();
        for dispute in disputes {
            if dispute.cases.is_empty()
                || dispute.reference.is_empty()
                || !dispute.reference.bytes().all(|b| b.is_ascii_graphic())
            {
                return Err("invalid dispute reference or empty case list".into());
            }
            for &id in dispute.cases {
                if references.insert(id, dispute.reference).is_some() {
                    return Err(format!("duplicate disputed case {id:?}").into());
                }
            }
        }
        Ok(Self {
            references,
            ledger: None,
        })
    }

    pub fn contains(&self, id: &str) -> bool {
        self.references.contains_key(id)
    }

    /// Check the entire inventory on every shard, including raw failures.
    pub fn validate(&self, contains: impl Fn(&str) -> bool) -> Result<(), Box<dyn Error>> {
        for id in self.references.keys() {
            if !contains(id) {
                return Err(format!("unknown disputed case {id:?}").into());
            }
        }
        Ok(())
    }

    /// Preserve each disputed observation. Withhold only an otherwise
    /// supported pass. An existing failure keeps its original cause.
    pub fn withhold(
        &mut self,
        id: &str,
        passed: bool,
        observation: &str,
    ) -> Result<bool, Box<dyn Error>> {
        let Some(reference) = self.references.get(id) else {
            return Ok(false);
        };
        let ledger = match &mut self.ledger {
            Some(file) => file,
            None => {
                let dir = env::var("TEST_UNDECLARED_OUTPUTS_DIR")?;
                let mut file = File::create_new(Path::new(&dir).join("disputes.tsv"))?;
                writeln!(file, "case\twithheld\tobservation\treference")?;
                self.ledger.insert(file)
            }
        };
        writeln!(ledger, "{id}\t{passed}\t{observation:?}\t{reference}")?;
        Ok(passed)
    }
}
