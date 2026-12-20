//! Derive the source substitutions, mock replies and expected trace from
//! the same requests so a variant only has to specify its inputs once.

use std::num::NonZeroUsize;

use anyhow::{Context, Result, bail, ensure};
use jillclimb_cases::{Case, Group, Source, digest};
use serde::{Deserialize, Serialize};

use crate::generator::catalogs::Binding;
use crate::generator::{Json, array, object, value};

const SEPARATOR: char = '\0';

pub struct Cell {
    pub name: String,
    calls: Vec<Call>,
    initial: Vec<(&'static str, Json)>,
    vars: Vec<(&'static str, String)>,
    width: Option<NonZeroUsize>,
    skip_first: bool,
    expected: Option<String>,
}

impl Cell {
    pub fn new(name: impl Into<String>, calls: impl IntoIterator<Item = Call>) -> Self {
        Self {
            name: name.into(),
            calls: calls.into_iter().collect(),
            initial: Vec::new(),
            vars: Vec::new(),
            width: None,
            skip_first: false,
            expected: None,
        }
    }

    pub fn initial(mut self, entries: impl IntoIterator<Item = (&'static str, Json)>) -> Self {
        self.initial.extend(entries);
        self
    }

    pub fn width(mut self, width: usize) -> Self {
        self.width = Some(NonZeroUsize::new(width).expect("empty batch"));
        self
    }

    pub fn skip_first_call(mut self) -> Self {
        // The guest awaits a prerequisite before dispatching the batch.
        self.skip_first = true;
        self
    }

    pub fn var(mut self, key: &'static str, literal: impl Into<String>) -> Self {
        self.vars.push((key, literal.into()));
        self
    }

    pub fn expect_text(mut self, text: impl Into<String>) -> Self {
        self.expected = Some(text.into());
        self
    }

    fn source(&self, mut template: &str) -> Result<String> {
        // Substitute once. A literal argument may itself contain an @ sign.
        let mut source = String::new();
        while let Some((prefix, rest)) = template.split_once('@') {
            let (key, suffix) = rest.split_once('@').context("unterminated placeholder")?;
            template = suffix;
            source.push_str(prefix);
            source.push_str(&self.literal(key)?);
        }
        source.push_str(template);
        Ok(source)
    }

    fn literal(&self, key: &str) -> Result<String> {
        #[derive(Deserialize)]
        struct Note {
            id: String,
        }

        let first = || self.calls.first().context("missing request");
        let batch = self
            .calls
            .get(usize::from(self.skip_first)..)
            .context("missing prerequisite call")?;
        Ok(match key {
            "arg" => first()?.args.to_string(),
            "patch" => serde_json::from_str(first()?.args.as_str())?,
            "args" => array(batch.iter().map(|c| &c.args)).to_string(),
            "calls" => batch
                .iter()
                .map(|c| format!("  tools.{}({})", c.name, c.args))
                .collect::<Vec<_>>()
                .join(",\n"),
            "ids" => {
                let mut ids = Vec::new();
                for call in &self.calls {
                    let Note { id } = serde_json::from_str(call.args.as_str())?;
                    ids.push(id);
                }
                value(ids).to_string()
            }
            _ => {
                let (_, literal) = self
                    .vars
                    .iter()
                    .find(|(k, _)| *k == key)
                    .with_context(|| format!("unknown placeholder @{key}@"))?;
                literal.clone()
            }
        })
    }

    fn trace(&self) -> (usize, Vec<Json>) {
        let mut peak = 0;
        let mut events = Vec::new();
        let mut calls = self.calls.iter().enumerate().peekable();
        while calls.peek().is_some() {
            let mut pending = Vec::new();
            let width = self.width.map_or(self.calls.len(), NonZeroUsize::get);
            for (i, call) in calls.by_ref().take(width) {
                events.push(value(("call", i, call.name, call.args.as_str())));
                peak = peak.max(pending.len() + 1);
                let settled = match &call.reply {
                    Ok(_) => value(("fulfill", i, call.ticks)),
                    Err(reason) => value(("reject", i, call.ticks, reason)),
                };
                if call.ticks == 0 {
                    events.push(settled);
                } else {
                    pending.push((call.ticks, settled));
                }
            }
            // Equal delays settle in dispatch order. A batch must finish
            // before the next batch can issue a request.
            pending.sort_by_key(|(ticks, _)| *ticks);
            events.extend(pending.into_iter().map(|(_, event)| event));
        }
        (peak, events)
    }

    pub fn encode(&self, case: &Case, catalog: &[Binding]) -> Result<String> {
        let source = match case.source.context("missing guest program")? {
            Source::Literal(program) => program.to_owned(),
            Source::Template(template) => self.source(template)?,
        };
        ensure!(
            !source.contains(SEPARATOR),
            "unexpected NUL in guest program"
        );
        let mut replies = Vec::new();
        let mut plan = Plan {
            steps: Vec::new(),
            keys: self.initial.iter().map(|(k, _)| *k).collect(),
        };
        let mut arg_bytes = 0;
        for call in &self.calls {
            ensure!(
                catalog.iter().any(|tool| tool.name == call.name),
                "unknown tool {}",
                call.name
            );
            arg_bytes += call.args.as_str().len();
            plan.steps.push((call.ticks, call.reply.is_err()));
            replies.push(match &call.reply {
                Ok(payload) => payload.clone(),
                Err(reason) => value(reason),
            });
        }

        match (&self.expected, case.group) {
            (Some(text), Group::Stress) => {
                let calls: Vec<_> = self.calls.iter().map(|c| c.name).collect();
                let emission = object([("type", value("text")), ("text", value(text))]);
                let answer = object([
                    ("emissions", array([emission])),
                    ("writes", value(crate::generator::data::Empty {})),
                    ("calls", value(calls)),
                ]);
                ensure!(
                    digest(answer.as_str().as_bytes()) == case.output,
                    "independent answer differs from pin"
                );
            }
            (None, Group::Control | Group::Typical) => {}
            _ => bail!("expected independent answer only for stress cases"),
        }

        let (peak, events) = self.trace();
        ensure!(
            source.len() == case.source_bytes,
            "guest source size differs from pin"
        );
        ensure!(
            replies.len() == case.calls && peak == case.overlap,
            "call count or overlap differs from pin"
        );
        ensure!(
            object(self.initial.iter().map(|(k, v)| (k, v)))
                .as_str()
                .len()
                == case.initial_bytes,
            "initial state size differs from pin"
        );
        let reply_bytes: usize = replies.iter().map(|r| r.as_str().len()).sum();
        ensure!(
            arg_bytes == case.arg_bytes && reply_bytes == case.reply_bytes,
            "request or reply size differs from pin"
        );

        let names: Vec<_> = catalog.iter().map(|t| &t.name).collect();
        let mut fixture = source;
        fixture.push(SEPARATOR);
        fixture.push_str(case.output);
        for field in [
            array([value(peak), array(events)]),
            value(plan),
            value(names),
            value(catalog),
        ]
        .iter()
        .chain(&replies)
        .chain(self.initial.iter().map(|(_, v)| v))
        {
            fixture.push(SEPARATOR);
            fixture.push_str(field.as_str());
        }
        Ok(fixture)
    }
}

#[derive(Serialize)]
struct Plan {
    steps: Vec<(usize, bool)>,
    keys: Vec<&'static str>,
}

#[derive(Clone)]
pub struct Call {
    name: &'static str,
    args: Json,
    reply: Result<Json, String>,
    ticks: usize,
}

impl Call {
    pub fn new(name: &'static str, args: Json, result: Json, ticks: usize) -> Self {
        Self {
            name,
            args,
            reply: Ok(result),
            ticks,
        }
    }

    pub fn reject(mut self, reason: impl Into<String>) -> Self {
        self.reply = Err(reason.into());
        self
    }
}
