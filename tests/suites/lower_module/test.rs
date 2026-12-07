#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bytecode::{
    Constant, ConstantId, Declaration, FunctionId, Instruction, ModuleEntry, ModuleEntryId, Target,
};
use jillclimb_host::{Local, run};
use jillclimb_interpreter::{CompileOptions, Goal, Policy, Program, compile};

fn module(source: &str) -> Program<Vec<u8>> {
    let options = CompileOptions {
        goal: Goal::Module,
        strict: false,
    };
    run(compile(&Local, source, options, &Policy::default())).unwrap()
}

fn rows(program: &Program<Vec<u8>>) -> Vec<ModuleEntry> {
    (0..program.sections().module_entries)
        .map(|index| program.module_entry(ModuleEntryId(index)).unwrap())
        .collect()
}

fn text(program: &Program<Vec<u8>>, id: ConstantId) -> String {
    let Some(Constant::String(name)) = program.constant(id) else {
        panic!("expected text");
    };
    let units: Vec<_> = program.text(name).unwrap().collect();
    String::from_utf16(&units).unwrap()
}

/// Source order, decoded aliases and attributes are preserved while static
/// imports and exports emit no executable instructions.
#[test]
fn requests() {
    let program = module(
        r"
        import d, {'\u{1f408}' as c} from 'a' with {'\x74ype': 'json'};
        export {c as 'cat'};
        export * from 'b';
        export * as ns from 'c';
        export {'a b' as ''} from 'd';
        import * as other from 'e';
        import 'f';
    ",
    );
    let mut requests = Vec::new();
    let mut imported = Vec::new();
    let mut exports = Vec::new();
    let mut attributes = Vec::new();
    let mut stars = 0;
    for entry in rows(&program) {
        match entry {
            ModuleEntry::Request { specifier } => requests.push(text(&program, specifier)),
            ModuleEntry::Attribute { key, value } => {
                attributes.push((text(&program, key), text(&program, value)))
            }
            ModuleEntry::Import { imported: name, .. } => imported.push(text(&program, name)),
            ModuleEntry::ImportNamespace { local } => assert_eq!(text(&program, local), "other"),
            ModuleEntry::Export { exported, .. }
            | ModuleEntry::ExportNamespace { exported }
            | ModuleEntry::ExportFrom { exported, .. } => exports.push(text(&program, exported)),
            ModuleEntry::ExportStar => stars += 1,
            _ => panic!("unexpected {entry:?}"),
        }
    }
    assert_eq!(requests, ["a", "b", "c", "d", "e", "f"]);
    assert_eq!(imported, ["default", "🐈"]);
    assert_eq!(exports, ["cat", "ns", ""]);
    assert_eq!(attributes, [("type".to_owned(), "json".to_owned())]);
    assert_eq!(stars, 1);
    assert_eq!(program.layout().instructions, 2);
}

/// Local declarations, nested var and exported functions are instantiated
/// before evaluation. Function display names and binding names remain distinct.
#[test]
fn declarations() {
    let program = module(
        "let x; export function f() {} { var v; } export {v}; export const c=1; export default function() {}",
    );
    let mut locals = Vec::new();
    let mut functions = Vec::new();
    for entry in rows(&program) {
        if let ModuleEntry::Binding { name, kind } = entry {
            locals.push((text(&program, name), kind));
        } else if let ModuleEntry::Function { name, function } = entry {
            let function = program.function(function).unwrap();
            assert!(function.strict);
            functions.push((text(&program, name), text(&program, function.name.unwrap())));
        }
    }
    assert_eq!(
        locals,
        [
            ("x".to_owned(), Declaration::Let),
            ("v".to_owned(), Declaration::Var),
            ("c".to_owned(), Declaration::Const)
        ]
    );
    assert_eq!(
        functions,
        [
            ("f".to_owned(), "f".to_owned()),
            ("*default*".to_owned(), "default".to_owned())
        ]
    );
    let top = program.bounds(None).unwrap();
    for index in top.start.0..top.end.0 {
        assert!(!matches!(
            program.instruction(Target(index)).unwrap(),
            Instruction::Declare { .. } | Instruction::Closure { .. }
        ));
    }
}

/// A default expression receives an inferred name and initializes a private
/// binding in the body. A named default declaration exports its live local.
#[test]
fn default_binding() {
    for (source, local, display, initializes) in [
        ("export default () => 42", "*default*", "default", true),
        ("export default class {}", "*default*", "default", true),
        ("export default class C {}", "C", "C", true),
        (
            "export default function named() {}",
            "named",
            "named",
            false,
        ),
    ] {
        let program = module(source);
        let function = program.function(FunctionId(0)).unwrap();
        assert_eq!(text(&program, function.name.unwrap()), display);
        assert!(rows(&program).iter().any(|entry|
            matches!(*entry, ModuleEntry::Export{ local: name, exported } if text(&program,name)==local && text(&program,exported)=="default")));
        let top = program.bounds(None).unwrap();
        let initialized = (top.start.0..top.end.0).any(|index|
            matches!(program.instruction(Target(index)), Some(Instruction::Initialize {name,..}) if text(&program,name)==local));
        assert_eq!(initialized, initializes);
    }
}

/// Exported patterns include all bound names in source order. Computed
/// keys and declarations inside default expressions introduce no exports.
#[test]
fn pattern_names() {
    let program = module(
        "export const { [key]: [a = function hidden() {},, ...tail], ...rest } = obj;
         export let [first, { prop: renamed }] = list;
         { var { key: v } = obj; } export { v as last };",
    );
    let mut exports = Vec::new();
    for row in rows(&program) {
        if let ModuleEntry::Export { local, exported } = row {
            exports.push((text(&program, local), text(&program, exported)));
        }
    }
    assert_eq!(
        exports,
        [
            ("a", "a"),
            ("tail", "tail"),
            ("rest", "rest"),
            ("first", "first"),
            ("renamed", "renamed"),
            ("v", "last"),
        ]
        .map(|(local, exported)| (local.to_owned(), exported.to_owned()))
    );
}
