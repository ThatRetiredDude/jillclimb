//! Acorn's Normal class-features-2022 profile, projected onto compile acceptance.
//! ASTs, offsets and error messages belong to Acorn. The loose and `CommonJS`
//! runner modes are separate. A registration's `loose` hint filters only
//! those loose modes, and `locations` affects AST metadata.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fs;

use jillclimb_observations::{Outcome, Result, Sha256};
use jillclimb_subject::{CompileOptions, Error, Goal, Subject, SyntaxFeatures};

const FILE: &str = "tests-class-features-2022.js";

// Require evidence of class syntax support before crediting a syntax error.
// The unresolved base and the throw are intentional. No program may run.
const VALID: &str = "throw 0; class C extends Base {
    #x; static #y; field = this.#x; [this.#x];
    get #g() {} set #g(x) {}
    static { this.#y = 1; }
    #m(obj) { super.prop; return #x in obj; }
}";

struct Registration<'a> {
    source: String,
    options: &'a str,
    goal: Goal,
    reject: bool,
}

impl Registration<'_> {
    fn expectation(&self) -> &'static str {
        if self.reject { "reject" } else { "accept" }
    }

    fn evaluate(&self, subject: &Subject) -> Outcome {
        let options = CompileOptions {
            goal: self.goal,
            ..CompileOptions::default()
        };
        let detail = format!("{}\t{}\t{}", self.expectation(), self.options, self.source);
        match subject.compile(&self.source, options) {
            Ok(_) if self.options == "ecmaVersion: 12" => {
                let features = SyntaxFeatures {
                    class_fields: false,
                    ..SyntaxFeatures::CURRENT
                };
                match subject.parse_with_features(&self.source, options, features) {
                    Ok(_) if self.reject => Outcome::Mismatch(format!("ES12 accepted\t{detail}")),
                    Ok(_) => Outcome::Pass(detail),
                    Err(Error::Syntax(offset)) if self.reject => {
                        // Ensure that ordinary classes remain available.
                        match subject.parse_with_features("class C { m() {} }", options, features) {
                            Ok(_) => Outcome::Pass(format!(
                                "ES12 syntax at {offset}, modern compiled\t{detail}"
                            )),
                            Err(error) => Outcome::from(error).with_detail("ES12 class control"),
                        }
                    }
                    Err(error) => Outcome::from(error).with_detail(&detail),
                }
            }
            Ok(_) if self.reject => Outcome::Mismatch(format!("compiled\t{detail}")),
            Ok(_) => Outcome::Pass(format!("compiled\t{detail}")),
            Err(Error::Syntax(offset)) => {
                let detail = format!("syntax at {offset}\t{detail}");
                if !self.reject {
                    return Outcome::Mismatch(detail);
                }
                // These legacy negatives have identical positive ES13 twins.
                // An accidental modern rejection cannot establish support.
                if self.options == "ecmaVersion: 12" {
                    return Outcome::Ambiguous(detail);
                }
                match subject.compile(VALID, options) {
                    Ok(_) => Outcome::Pass(detail),
                    Err(Error::Syntax(at)) => {
                        Outcome::Unsupported(format!("control syntax at {at}\t{detail}"))
                    }
                    Err(error) => Outcome::from(error).with_detail(&format!("control\t{detail}")),
                }
            }
            Err(error) => Outcome::from(error).with_detail(&detail),
        }
    }
}

// Read only the literal forms in the pinned registrations. Reject unknown
// escapes and template interpolation. Never evaluate fixture or driver code.
fn literal(input: &str) -> Result<(String, &str)> {
    let mut chars = input.chars();
    let Some(quote @ ('"' | '\'' | '`')) = chars.next() else {
        return Err("expected Acorn string literal".into());
    };
    let mut value = String::new();
    while let Some(c) = chars.next() {
        if c == quote {
            return Ok((value, chars.as_str().trim_start()));
        }
        match c {
            '\\' => match chars.next() {
                Some('\\') => value.push('\\'),
                Some('n') => value.push('\n'),
                _ => return Err("unknown Acorn literal escape".into()),
            },
            '$' if quote == '`' && chars.as_str().starts_with('{') => {
                return Err("interpolated Acorn fixture".into());
            }
            '\n' if quote != '`' => return Err("unexpected newline in literal".into()),
            _ => value.push(c),
        }
    }
    Err("unterminated Acorn literal".into())
}

fn registration(input: &str) -> Result<(Registration<'_>, &str)> {
    let (reject, input) = if let Some(input) = input.strip_prefix("test(") {
        (false, input)
    } else {
        (
            true,
            input
                .strip_prefix("testFail(")
                .ok_or("unknown registration")?,
        )
    };
    let (source, input) = literal(input)?;
    let input = input
        .strip_prefix(',')
        .ok_or("missing assertion")?
        .trim_start();
    let input = if reject {
        let (message, rest) = literal(input)?;
        if message.is_empty() {
            return Err("empty Acorn error assertion".into());
        }
        rest
    } else if let Some(rest) = input.strip_prefix("{}") {
        rest
    } else {
        // Nonempty ASTs in this file are indented object literals. Only
        // the closing brace of the root object occurs at column zero.
        let (body, rest) = input
            .strip_prefix('{')
            .ok_or("missing AST")?
            .split_once("\n}")
            .ok_or("unterminated AST")?;
        if body.lines().skip(1).any(|line| !line.starts_with(' ')) {
            return Err("unexpected text in AST".into());
        }
        rest
    };
    // Missing ecmaVersion would mean ES5 in the driver. Require the original
    // options verbatim so ES12 negatives get both grammar checks.
    let (options, rest) = input
        .strip_prefix(',')
        .ok_or("missing options")?
        .trim_start()
        .strip_prefix('{')
        .ok_or("invalid options")?
        .split_once("})")
        .ok_or("unterminated registration")?;
    let options = options.trim();
    let goal = match options {
        "ecmaVersion: 13, sourceType: \"module\"" => Goal::Module,
        "ecmaVersion: 12"
        | "ecmaVersion: 13"
        | "ecmaVersion: 13, locations: true"
        | "ecmaVersion: 13, loose: false"
        | "ecmaVersion: 13, loose: true"
        | "allowReturnOutsideFunction: true, ecmaVersion: 13" => Goal::Script,
        _ => return Err("unknown Acorn options".into()),
    };
    Ok((
        Registration {
            source,
            options,
            goal,
            reject,
        },
        rest.strip_prefix(';').unwrap_or(rest),
    ))
}

fn inventory(file: &str) -> Result<Vec<(String, Registration<'_>)>> {
    let mut cases = Vec::new();
    let (header, mut input) = file.split_once("\n}\n").ok_or("missing driver imports")?;
    if header.lines().count() != 3 {
        return Err("unexpected driver imports".into());
    }
    let mut line = 5;
    let mut excluded = Vec::new();
    while !input.is_empty() {
        let rest = if input.starts_with("//") || input.starts_with('\n') {
            input.split_once('\n').ok_or("unterminated comment")?.1
        } else {
            let (case, rest) = registration(input)?;
            match line {
                // Test262 language/statements/class/elements/syntax/early-errors/
                // grammar-{,static-}privatename-constructor.js.
                2044 | 2045 => excluded.push(line),
                // Explicitly nonstandard allowance absent from the public API.
                6395 if case.options.starts_with("allowReturnOutsideFunction:") => {
                    excluded.push(line)
                }
                _ if case.options.starts_with("allowReturnOutsideFunction:") => {
                    return Err("unexpected permissive Acorn option".into());
                }
                _ => cases.push((format!("{FILE}:{line}"), case)),
            }
            rest
        };
        line += input[..input.len() - rest.len()].matches('\n').count();
        input = rest;
    }
    if excluded != [2044, 2045, 6395] {
        return Err("Acorn exclusions changed".into());
    }
    // Independently frozen TSV over the decoded registrations. The ordered
    // ID digest alone would not detect a change to the literal decoder.
    let mut inventory = Sha256::new();
    for (id, case) in &cases {
        let mut source = Sha256::new();
        source.update(case.source.as_bytes());
        let row = format!(
            "{id}\t{}\t{}\t{}\n",
            case.expectation(),
            case.options,
            source.finish()
        );
        inventory.update(row.as_bytes());
    }
    if inventory.finish() != "8bacf2ef561acec375733d39ba08f17d18b53ec3f4e51fa268781c98f5f5a1fd" {
        return Err("decoded Acorn registrations changed".into());
    }
    Ok(cases)
}

/// Every original registration in the frozen profile reaches public compilation.
#[test]
fn profile() -> Result<()> {
    let file = fs::read_to_string(jillclimb_observations::upstream()?.join("test").join(FILE))?;
    let cases = inventory(&file)?;
    let subject = Subject::new()?;
    jillclimb_observations::run(cases, |case| case.evaluate(&subject))
}

/// The fixture decoder preserves line terminators and guest Unicode escapes
/// and fails closed on executable source expressions and unknown options.
#[test]
fn literal_framing() -> Result<()> {
    assert_eq!(literal(r#""\\u0041\n𩸽""#)?.0, "\\u0041\n𩸽");
    assert_eq!(literal("`a\nb`")?.0, "a\nb");
    for input in [
        "test(`${x}`, {}, {ecmaVersion: 13})",
        "test('x' + 'y', {}, {ecmaVersion: 13})",
        "test('x', {}, {})",
        "test('x', {}, {ecmaVersion: 13, allowSuperOutsideMethod: true})",
        "testFail('x', '', {ecmaVersion: 13})",
    ] {
        assert!(registration(input).is_err());
    }
    Ok(())
}

/// Swapping either expectation must fail. A throw after compilation is
/// irrelevant, while an unsupported compiler must never satisfy a negative.
#[test]
fn verdict_controls() -> Result<()> {
    let subject = Subject::new()?;
    let mut case = Registration {
        source: VALID.into(),
        options: "ecmaVersion: 13",
        goal: Goal::Script,
        reject: true,
    };
    assert!(matches!(case.evaluate(&subject), Outcome::Mismatch(_)));
    case.source = "class C { #p; #p }".into();
    assert!(matches!(case.evaluate(&subject), Outcome::Pass(_)));
    case.reject = false;
    assert!(matches!(case.evaluate(&subject), Outcome::Mismatch(_)));
    assert!(matches!(
        Outcome::from(Error::Unsupported),
        Outcome::Unsupported(_)
    ));
    Ok(())
}

/// The option in the registration selects the grammar goal. The same
/// source is valid as a module and invalid as an ordinary script.
#[test]
fn module_goal() -> Result<()> {
    let subject = Subject::new()?;
    let (module, _) =
        registration(r#"test("export class C {}", {}, {ecmaVersion: 13, sourceType: "module"})"#)?;
    let (script, _) = registration(r#"test("export class C {}", {}, {ecmaVersion: 13})"#)?;
    assert!(matches!(module.evaluate(&subject), Outcome::Pass(_)));
    assert!(matches!(script.evaluate(&subject), Outcome::Mismatch(_)));
    Ok(())
}

/// Even substitutions that leave every ordered ID intact must stop
/// inventory construction before any registration reaches the compiler.
#[test]
fn changed_registration() -> Result<()> {
    let file = fs::read_to_string(jillclimb_observations::upstream()?.join("test").join(FILE))?;
    let changed = file.replacen("class C { aaa }", "class C { bbb }", 1);
    assert!(inventory(&changed).is_err());
    Ok(())
}
