mod catalogs;
mod cell;
mod data;
pub mod json;
#[path = "recipes.rs"]
mod recipes;

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufWriter, Write};
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use jillclimb_cases::{Case, digest};

use self::catalogs::Catalogs;
use self::cell::{Call, Cell};
use self::json::{Json, array, object, value};

struct Output {
    dir: PathBuf,
    remaining: BTreeMap<&'static str, &'static Case>,
    catalogs: Catalogs,
}

impl Output {
    fn take(&mut self, family: &str, name: &str) -> Result<&'static Case> {
        let case = self
            .remaining
            .remove(name)
            .with_context(|| format!("unknown or repeated case {name}"))?;
        ensure!(
            case.family == family,
            "{name} belongs to {}, got {family}",
            case.family
        );
        Ok(case)
    }

    fn write(&self, case: &Case, bytes: &[u8]) -> Result<()> {
        let actual = digest(bytes);
        ensure!(
            actual == case.digest,
            "{case} digest mismatch (expected {}, got {actual})",
            case.digest
        );
        fs::write(self.dir.join(case.name), bytes)
            .with_context(|| format!("could not write {case}"))
    }

    fn json(&mut self, family: &str, name: &str, data: Json) -> Result<()> {
        let case = self.take(family, name)?;
        let bytes = data.as_str().as_bytes();
        ensure!(
            bytes.len() == case.source_bytes
                && case.output == "-"
                && [
                    case.bindings,
                    case.calls,
                    case.overlap,
                    case.initial_bytes,
                    case.arg_bytes,
                    case.reply_bytes
                ] == [0; 6],
            "invalid JSON pin for {case}"
        );
        self.write(case, bytes)
    }

    fn modules(&mut self, family: &str, cells: impl IntoIterator<Item = Cell>) -> Result<()> {
        for cell in cells {
            let case = self.take(family, &cell.name)?;
            let catalog = self
                .catalogs
                .get(&case.bindings)
                .with_context(|| format!("missing catalog for {case}"))?;
            let fixture = cell
                .encode(case, catalog)
                .with_context(|| format!("could not generate {case}"))?;
            self.write(case, fixture.as_bytes())?;
        }
        Ok(())
    }
}

fn envelope(payload: &Json, structured: bool) -> Json {
    let text = object([("type", value("text")), ("text", value(payload.as_str()))]);
    let mut fields = vec![("content", array([text]))];
    if structured {
        fields.push(("structuredContent", payload.clone()));
    }
    fields.push(("isError", value(false)));
    object(fields)
}

pub fn materialize(dir: PathBuf) -> Result<()> {
    let mut out = Output {
        dir,
        remaining: Case::all().map(|case| (case.name, case)).collect(),
        catalogs: catalogs::catalogs(),
    };
    fs::create_dir_all(&out.dir)?;
    recipes::generate(&mut out)?;
    ensure!(
        out.remaining.is_empty(),
        "missing inputs for {:?}",
        out.remaining.keys()
    );
    let mut manifest = BufWriter::new(fs::File::create(out.dir.join("manifest.tsv"))?);
    for case in Case::all() {
        writeln!(manifest, "{}", case.manifest_row)?;
    }
    manifest.flush()?;
    Ok(())
}
