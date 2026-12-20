//! Each catalog file is named for its binding count. A token gives the
//! binding index followed by letters A–M selecting description phrases.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

const NAMED: &[(&str, &str)] = &[
    ("apply_patch", "(patch:string): Promise<{}>"),
    (
        "exec_command",
        "(args: {cmd:string; workdir?:string; max_output_tokens?:number; yield_time_ms?:number}): Promise<{output:string; session_id?:number; exit_code?:number}>",
    ),
    (
        "lookup_symbol",
        "(args:{path:string;scope:string}): Promise<{symbols:{name:string;line:number;kind:string}[]}>",
    ),
    (
        "mcp__library__get_note",
        "(args:{id:string}): Promise<NoteResult>",
    ),
    (
        "mcp__library__search",
        "(args:{query?:string;limit:number;cursor?:string;sort?:string;fields?:string[]}): Promise<SearchResult>",
    ),
    (
        "mcp__sheets__read_range",
        "(args:{sheet:string;range:string}): Promise<GridResult>",
    ),
    (
        "mcp__sheets__update_cells",
        "(args:{sheet:string;range:string;rows:unknown[]}): Promise<WriteResult>",
    ),
    (
        "update_plan",
        "(args:{plan:{step:string;status:string}[]}): Promise<{}>",
    ),
    (
        "validate_plan",
        "(args:{changes:unknown[];dryRun:boolean}): Promise<CheckResult>",
    ),
    (
        "view_image",
        "(args:{path:string}): Promise<{content:unknown[]}>",
    ),
    (
        "write_stdin",
        "(args: {session_id:number; chars:string; yield_time_ms?:number; max_output_tokens?:number}): Promise<{output:string; session_id?:number; exit_code?:number}>",
    ),
];

// A selects the first phrase, M the last.
const PHRASES: &[&str] = &[
    "A partial page may still include a cursor. Do not infer the end from the row count.",
    "Document titles may be repeated. Use the identifier to request one specific revision.",
    "Filter by region before using the final projection to avoid duplicate names.",
    "Grouping uses the current label and is case sensitive.",
    "Intervals use an inclusive lower bound and an exclusive upper bound.",
    "Only matching entries are returned; try a shorter phrase for broader results.",
    "Pass a list of fields to reduce response size. An empty list selects the defaults.",
    "Rows can include accented names, index numbers, and free-form notes.",
    "Status labels can change while related records are being reviewed.",
    "The cursor identifies the next page; leave it out for the first request.",
    "The last change time is in UTC. Results have stable identifiers.",
    "The maximum number of entries depends on the requested fields and the display format.",
    "Use a stock sheet or inventory range.",
];
const FAMILIES: &[&str] = &[
    "archive",
    "garden",
    "notes",
    "inventory",
    "delivery",
    "printing",
    "layout",
    "records",
    "weather",
    "depot",
    "schedule",
    "shop",
    "platform",
];
const VERBS: &[&str] = &[
    "list", "get", "find", "search", "inspect", "read", "match", "collect", "preview", "lookup",
    "open",
];
const PAGE: &str = "(args: {query:string; limit?:number; cursor?:string; include?:string[]; exact?:boolean}): Promise<Page>";

pub type Catalogs = BTreeMap<usize, Vec<Binding>>;

#[derive(Serialize)]
pub struct Binding {
    pub(super) name: String,
    pub(super) description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    signature: Option<String>,
}

impl Binding {
    fn new(position: usize, recipe: &str) -> Self {
        let (index, codes) = recipe.split_at(
            recipe
                .find(char::is_alphabetic)
                .expect("missing description phrases"),
        );
        let index = index.parse::<usize>().expect("invalid binding index");
        let (name, parameters) = if let Some(&(name, parameters)) = NAMED.get(index) {
            (name.to_owned(), parameters)
        } else {
            let n = index - NAMED.len();
            let family = FAMILIES[n % FAMILIES.len()];
            let verb = VERBS[n / FAMILIES.len() % VERBS.len()];
            (format!("mcp__{family}__{verb}_{n}"), PAGE)
        };
        let (family, method) = name
            .strip_prefix("mcp__")
            .and_then(|tool| tool.split_once("__"))
            .unwrap_or(("workspace", &name));
        let mut title = method.replace('_', " ");
        title[..1].make_ascii_uppercase();
        let declaration = format!("declare const tools: {{ {name}{parameters}; }};");
        let mut description = format!(
            "{title} for {family}. This offline fixture is part of the {family} collection."
        );
        for code in codes.bytes() {
            assert!((b'A'..=b'M').contains(&code), "unknown phrase in {recipe}");
            description.push(' ');
            description.push_str(PHRASES[usize::from(code - b'A')]);
        }
        description.push_str("\n\nTool declaration:\n");
        description.push_str(&declaration);
        let show = !position.is_multiple_of(3) || name == "mcp__sheets__read_range";
        Self {
            name,
            description,
            signature: show.then_some(declaration),
        }
    }
}

pub fn catalogs() -> Catalogs {
    let mut catalogs = Catalogs::new();
    for &(count, block) in crate::generator::recipes::CATALOGS {
        let bindings: Vec<_> = block
            .split_ascii_whitespace()
            .enumerate()
            .map(|(position, recipe)| Binding::new(position, recipe))
            .collect();
        assert_eq!(bindings.len(), count, "wrong size for catalog {count}");
        let mut names = BTreeSet::new();
        for binding in &bindings {
            assert!(
                names.insert(&binding.name),
                "duplicate tool {}",
                binding.name
            );
        }
        assert!(
            catalogs.insert(count, bindings).is_none(),
            "duplicate catalog size"
        );
    }
    catalogs
}
