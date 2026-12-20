//! Boa's `Map` and `RegExp` language actions. One case is one ordered sequence of
//! separate Script evaluations in a fresh context, as in `core/engine/src/lib.rs`.
//! The pinned Rust files are input data only. Discard no JavaScript assertions.
//! Sequences that compare Boa's native diagnostics run without a grade.
//! For early errors, render identified public compiler diagnostics in Boa's
//! spelling. For runtime exceptions, read the original guest error's message.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fmt::Write;
use std::fs;

use jillclimb_observations::{Outcome, Result, Sha256};
use jillclimb_subject::{
    CompileError, CompileOptions, Error, ErrorKind, Grants, Observed, RegExpSyntax, Session,
    Subject, SyntaxCause,
};

// Independently expanded language actions, in upstream order.
const ACTION_DIGEST: &str = "2f6f3fabbc3182fa6e409b4d726d6091fc67ad68fbf0b9a5c599284bffe532a5";

#[derive(Debug)]
struct Action {
    ordinal: usize,
    source: String,
    expected: Expected,
}

impl Action {
    // A missing intrinsic can also raise TypeError. Require a successful
    // operation on a compatible input before accepting a negative assertion.
    fn prerequisite(&self) -> Option<&'static str> {
        if self.source.contains("getOrInsertComputed") {
            Some(include_str!("cases/get_or_insert.js"))
        } else if self.source == "let map = Map()" {
            Some(include_str!("cases/empty_map.js"))
        } else if self.source.starts_with("RegExp.escape(") {
            Some(include_str!("cases/escape.js"))
        } else if self.source.starts_with("search.value.call(") {
            Some(include_str!("cases/search.js"))
        } else {
            None
        }
    }

    fn evaluate(
        &self,
        session: &Session<'_>,
        trace: &mut String,
    ) -> std::result::Result<Step, Error> {
        let observed = match session.compile_detailed(&self.source, CompileOptions::default()) {
            Ok(code) => session.execute(&code),
            Err(error @ CompileError::Syntax { offset, cause }) => {
                write!(trace, " #{}=Err({error:?})", self.ordinal).unwrap();
                let Expected::Native(ErrorKind::Syntax, text) = &self.expected else {
                    return Err(error.into());
                };
                let pattern = match cause {
                    Some(SyntaxCause::RegExp(cause)) => Some(cause),
                    None | Some(SyntaxCause::Grammar(_) | SyntaxCause::Literal(_)) => None,
                };
                let Some(message) = literal_message(&self.source, offset, pattern)? else {
                    return Ok(Step::Diagnostic(Outcome::Unsupported(format!(
                        "no diagnostic for {:?}",
                        self.expected
                    ))));
                };
                write!(trace, " rendered={message:?}").unwrap();
                return Ok(self.diagnostic(message == *text));
            }
            Err(error @ CompileError::Fault(_)) => Err(error.into()),
        };
        write!(trace, " #{}={observed:?}", self.ordinal).unwrap();
        let matched = match (&self.expected, observed) {
            (_, Ok(value)) => self.expected.matches(&value),
            (
                Expected::Native(ErrorKind::Type, text),
                Err(Error::Throw(Some(ErrorKind::Type), Observed::Object(error))),
            ) => {
                let Some(probe) = self.prerequisite() else {
                    return Ok(Step::Stop(Outcome::Infrastructure(
                        "unknown native-error prerequisite".into(),
                    )));
                };
                let support = session.script(probe);
                write!(trace, " prerequisite={support:?}").unwrap();
                match support {
                    Ok(Observed::Boolean(true)) => {}
                    Ok(_) | Err(Error::Throw(..)) => {
                        return Ok(Step::Stop(Outcome::Unsupported(
                            "native-error prerequisite failed".into(),
                        )));
                    }
                    Err(e) => return Err(e),
                }
                // Use the original branded throw. Do not wrap or reevaluate
                // the tested script, or accept an ordinary object's name.
                let Observed::Object(getter) =
                    session.script(include_str!("cases/error_message.js"))?
                else {
                    return Ok(Step::Stop(Outcome::Unsupported(
                        "missing diagnostic reader".into(),
                    )));
                };
                let diagnostic = session.call_object(&getter, &error)?;
                write!(trace, " message={diagnostic:?}").unwrap();
                let equal = matches!(diagnostic, Observed::String(units) if units.iter().copied().eq(text.encode_utf16()));
                return Ok(self.diagnostic(equal));
            }
            (_, Err(error)) => return Err(error),
        };
        if matched {
            Ok(Step::Matched)
        } else {
            Ok(Step::Stop(Outcome::Mismatch(format!(
                "expected {:?}",
                self.expected
            ))))
        }
    }

    fn diagnostic(&self, equal: bool) -> Step {
        if equal {
            Step::Matched
        } else {
            Step::Diagnostic(Outcome::Mismatch(format!("expected {:?}", self.expected)))
        }
    }
}

enum Step {
    Matched,
    Diagnostic(Outcome),
    Stop(Outcome),
}

#[derive(Debug)]
enum Expected {
    Run,
    True,
    Undefined,
    Null,
    Number(i32),
    Text(String),
    Native(ErrorKind, String),
}

impl Expected {
    // JsValue::PartialEq uses SameValueZero (core/engine/src/value/hash.rs).
    fn matches(&self, value: &Observed) -> bool {
        match (self, value) {
            (Self::Run, _)
            | (Self::True, Observed::Boolean(true))
            | (Self::Undefined, Observed::Undefined)
            | (Self::Null, Observed::Null) => true,
            (Self::Number(n), Observed::Number(v)) => f64::from(*n) == *v,
            (Self::Text(s), Observed::String(v)) => s.encode_utf16().eq(v.iter().copied()),
            _ => false,
        }
    }
}

/// Reads only the action and literal forms present at the pin.
struct Reader<'a> {
    rest: &'a str,
}

impl<'a> Reader<'a> {
    fn new(rest: &'a str) -> Self {
        Self { rest }
    }

    fn token(&mut self, prefix: &str) -> bool {
        self.rest = self.rest.trim_start();
        while self.rest.starts_with("//") {
            self.rest = self
                .rest
                .split_once('\n')
                .map_or("", |(_, s)| s.trim_start());
        }
        let Some(rest) = self.rest.strip_prefix(prefix) else {
            return false;
        };
        self.rest = rest;
        true
    }

    fn require(&mut self, token: &str) -> Result<()> {
        if !self.token(token) {
            return Err(format!("expected {token:?}, got {:.60}", self.rest).into());
        }
        Ok(())
    }

    fn through(&mut self, end: &str) -> Result<&'a str> {
        let (head, tail) = self.rest.split_once(end).ok_or("missing delimiter")?;
        self.rest = tail;
        Ok(head)
    }

    fn literal(&mut self) -> Result<String> {
        if self.token("r#\"") {
            return Ok(self.through("\"#")?.to_owned());
        }
        if self.token("r\"") {
            return Ok(self.through("\"")?.to_owned());
        }
        self.require("\"")?;
        let mut value = String::new();
        let mut chars = self.rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => {
                    self.rest = chars.as_str();
                    return Ok(value);
                }
                '\\' => match chars.next() {
                    Some(escaped @ ('\\' | '"')) => value.push(escaped),
                    _ => return Err("unknown Rust escape".into()),
                },
                _ => value.push(c),
            }
        }
        Err("unterminated Rust string".into())
    }

    fn script(&mut self, regex: Option<&str>) -> Result<String> {
        if self.token("regex") {
            return Ok(regex.ok_or("unbound regex")?.to_owned());
        }
        if !self.token("indoc!") {
            return self.literal();
        }
        self.require("{")?;
        let raw = self.literal()?;
        self.require("}")?;
        // Each indoc at this pin starts on a new line, uses spaces for
        // indentation, and ends with a newline before the closing delimiter.
        let lines = raw.strip_prefix('\n').ok_or("unexpected indoc opening")?;
        let (body, tail) = lines.rsplit_once('\n').ok_or("missing indoc line")?;
        if !tail.trim_matches(' ').is_empty() || body.contains('\t') {
            return Err("unknown indoc indentation".into());
        }
        let indent = body
            .lines()
            .map(|s| s.len() - s.trim_start_matches(' ').len())
            .min()
            .ok_or("empty indoc")?;
        let mut code = String::new();
        for line in body.lines() {
            code.push_str(line.get(indent..).ok_or("invalid indentation")?);
            code.push('\n');
        }
        Ok(code)
    }

    fn expected_value(&mut self) -> Result<Expected> {
        if self.token("JsValue::undefined()") {
            return Ok(Expected::Undefined);
        }
        if self.token("JsValue::null()") {
            return Ok(Expected::Null);
        }
        if self.token("js_str!(") || self.token("js_string!(") {
            let value = self.literal()?;
            self.require(")")?;
            return Ok(Expected::Text(value));
        }
        let end = self.rest.find([',', ')']).ok_or("missing number")?;
        let (number, tail) = self.rest.split_at(end);
        self.rest = tail;
        Ok(Expected::Number(number.trim().parse()?))
    }

    fn native_error(&mut self, message: Option<&str>) -> Result<Expected> {
        self.require(",")?;
        let kind = if self.token("JsNativeErrorKind::Type") {
            ErrorKind::Type
        } else {
            self.require("JsNativeErrorKind::Syntax")?;
            ErrorKind::Syntax
        };
        self.require(",")?;
        let text = if self.token("ERROR") {
            message.ok_or("unbound ERROR")?.to_owned()
        } else {
            self.literal()?
        };
        Ok(Expected::Native(kind, text))
    }

    fn binding(&mut self, header: &str) -> Result<Option<String>> {
        if !self.token(header) {
            return Ok(None);
        }
        let value = self.literal()?;
        self.require(";")?;
        Ok(Some(value))
    }

    fn sequence(&mut self, id: &str, harness: &str) -> Result<Vec<Action>> {
        let regex = self.binding("let regex =")?;
        let message = self.binding("const ERROR: &str =")?;
        self.require("run_test_actions([")?;
        let mut ordinal = 0;
        let mut actions = Vec::new();
        while !self.token("]") {
            ordinal += 1;
            self.require("TestAction::")?;
            let kind = self.through("(")?;
            // Only this Rust implementation-type check is excluded from
            // species. Retain the other 13 actions at their original ordinals.
            if kind == "assert_with_op" && id == "boa/regexp/species" && ordinal == 12 {
                self.require("\"accessor\", |v, _| {")?;
                self.require("v.as_object()")?;
                self.require(".is_some_and(|o| o.is::<NativeFunctionObject>())")?;
                self.require("}),")?;
                continue;
            }
            let source = if kind == "run_harness" {
                harness.to_owned()
            } else {
                self.script(regex.as_deref())?
            };
            let expected = match kind {
                "run_harness" | "run" => Expected::Run,
                "assert" => Expected::True,
                "assert_eq" => {
                    self.require(",")?;
                    self.expected_value()?
                }
                "assert_native_error" => self.native_error(message.as_deref())?,
                _ => return Err(format!("unhandled Boa action {kind}").into()),
            };
            self.token(",");
            self.require(")")?;
            actions.push(Action {
                ordinal,
                source,
                expected,
            });
            if !self.token(",") {
                self.require("]")?;
                break;
            }
        }
        self.require(");")?;
        self.require("}")?;
        if actions.is_empty() {
            return Err("empty sequence".into());
        }
        Ok(actions)
    }

    fn cases(&mut self, family: &str, harness: &str) -> Result<Vec<(String, Vec<Action>)>> {
        while self.token("use ") {
            self.through(";")?;
        }
        let mut cases = Vec::new();
        while self.token("#[test]") {
            self.require("fn ")?;
            let name = self.through("() {")?;
            let id = format!("boa/{family}/{name}");
            if id == "boa/map/recursive_display" {
                // Both assertions check Boa's Rust pretty printer for cyclic
                // values. No language-level expectation in this sequence.
                self.through("\n}")?;
                continue;
            }
            let actions = self.sequence(&id, harness)?;
            cases.push((id, actions));
        }
        if !self.rest.is_empty() {
            return Err("unconsumed Boa fixtures".into());
        }
        Ok(cases)
    }
}

// Boa's lexer/regex.rs wraps a regress error at the literal start.
// Its UTF-8 cursor counts code points from one and consumes CRLF together.
// Render only identified causes. Never infer a reason from the pattern.
fn literal_message(
    source: &str,
    offset: usize,
    cause: Option<RegExpSyntax>,
) -> std::result::Result<Option<String>, Error> {
    let reason = match cause {
        Some(RegExpSyntax::AtomCharacter) => "Invalid atom character",
        Some(RegExpSyntax::Quantifier) => "Invalid quantifier",
        None
        | Some(
            RegExpSyntax::Pattern
            | RegExpSyntax::Backreference
            | RegExpSyntax::Flags
            | RegExpSyntax::UnclosedGroup
            | RegExpSyntax::UnmatchedParenthesis
            | RegExpSyntax::UnclosedClass
            | RegExpSyntax::ReversedRange,
        ) => return Ok(None),
    };
    let Some((prefix, rest)) = source.split_at_checked(offset) else {
        return Err(Error::Setup("invalid syntax offset".into()));
    };
    if !rest.starts_with('/') {
        return Err(Error::Setup("expected literal at syntax offset".into()));
    }
    let mut line = 1_usize;
    let mut column = 1_usize;
    let mut chars = prefix.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            chars.next_if_eq(&'\n');
        }
        if matches!(c, '\r' | '\n' | '\u{2028}' | '\u{2029}') {
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    Ok(Some(format!(
        "Invalid regular expression literal: {reason} at line {line}, col {column}"
    )))
}

fn sequence(subject: &Subject, actions: &[Action]) -> Outcome {
    let mut trace = String::new();
    let run = subject.run(Grants::default(), |session| {
        // Continue after a diagnostic-only failure to observe the remaining
        // scripts. The expected exception occurred. Keep the mismatch visible,
        // and let a subsequent host failure invalidate the run.
        let mut diagnostic = None;
        for action in actions {
            if diagnostic.is_some() {
                trace.push_str(" post-failure");
            }
            match action.evaluate(session, &mut trace)? {
                Step::Matched => {}
                Step::Diagnostic(failure) => {
                    write!(trace, " diagnostic={failure:?}").unwrap();
                    diagnostic.get_or_insert(failure);
                }
                Step::Stop(failure) => return Ok(failure),
            }
        }
        Ok(diagnostic.unwrap_or_else(|| Outcome::Pass("complete".into())))
    });
    if let Some(prior) = run.withheld() {
        write!(trace, " withheld={prior:?}").unwrap();
    }
    run.result.unwrap_or_else(Outcome::from).with_detail(&trace)
}

// One LF-terminated TSV row per action. Script and payload are lowercase
// UTF-8 hex so delimiters, escape sequences and whitespace stay unambiguous.
fn digest(cases: &[(String, Vec<Action>)]) -> Result<String> {
    let mut hash = Sha256::new();
    for (id, actions) in cases {
        for action in actions {
            let (token, payload) = match &action.expected {
                Expected::Run => ("run", String::new()),
                Expected::True => ("assert", String::new()),
                Expected::Undefined => ("undefined", String::new()),
                Expected::Null => ("null", String::new()),
                Expected::Number(n) => ("number", n.to_string()),
                Expected::Text(s) => ("string", s.clone()),
                Expected::Native(ErrorKind::Type, s) => ("Type", s.clone()),
                Expected::Native(ErrorKind::Syntax, s) => ("Syntax", s.clone()),
                Expected::Native(_, _) => return Err("unhandled native error kind".into()),
            };
            let mut line = format!("{id}\t{}\t", action.ordinal);
            for byte in action.source.bytes() {
                write!(line, "{byte:02x}")?;
            }
            write!(line, "\t{token}\t")?;
            for byte in payload.bytes() {
                write!(line, "{byte:02x}")?;
            }
            line.push('\n');
            hash.update(line.as_bytes());
        }
    }
    Ok(hash.finish())
}

fn inventory() -> Result<Vec<(String, Vec<Action>)>> {
    let root = jillclimb_observations::upstream()?.join("core/engine/src");
    let engine = fs::read_to_string(root.join("lib.rs"))?;
    let mut reader = Reader::new(&engine);
    reader.through("Inner::RunHarness => {")?;
    reader.through("r#\"")?;
    let harness = reader.through("\"#")?;
    let mut cases = Vec::new();
    for family in ["map", "regexp"] {
        let fixture = fs::read_to_string(root.join("builtins").join(family).join("tests.rs"))?;
        cases.extend(Reader::new(&fixture).cases(family, harness)?);
    }
    Ok(cases)
}

/// Every original language action must complete in order in its own test's
/// context. Any failed assertion fails the sequence, as in Boa.
#[test]
fn map_and_regexp() -> Result<()> {
    let cases = inventory()?;
    assert_eq!(digest(&cases)?, ACTION_DIGEST);
    let subject = Subject::new()?;
    jillclimb_observations::run(cases, |actions| sequence(&subject, &actions))
}

/// Unknown macros, implementation callbacks and missing actions fail closed.
#[test]
fn reject_unmodeled_actions() {
    for action in [
        "",
        "TestAction::run(unknown!(\"1\"))",
        "TestAction::assert_eq(\"1\", other!(\"1\"))",
        "TestAction::assert_with_op(\"1\", |v, _| true)",
        "TestAction::assert_context(|_| true)",
        "TestAction::run(regex)",
        "TestAction::assert_native_error(\"1\", JsNativeErrorKind::Type, ERROR)",
    ] {
        let body = format!("run_test_actions([{action}]); }}");
        assert!(
            Reader::new(&body).sequence("control", "").is_err(),
            "{body}"
        );
    }
}

/// A truthy value cannot satisfy assert. Equality preserves type, UTF-16
/// code units, and Boa's treatment of signed zero.
#[test]
fn typed_comparisons() {
    assert!(!Expected::True.matches(&Observed::Number(1.0)));
    assert!(!Expected::Number(1).matches(&Observed::Boolean(true)));
    assert!(Expected::Number(0).matches(&Observed::Number(-0.0)));
    assert!(!Expected::Undefined.matches(&Observed::Null));
    assert!(!Expected::Text("�".into()).matches(&Observed::String(vec![0xd800])));
    assert!(Expected::Text("😊".into()).matches(&Observed::String(vec![0xd83d, 0xde0a])));
}

/// A correctly branded throw still needs its exact message and evidence that
/// the operation works on a compatible receiver. Lookalike objects lose.
#[test]
fn native_error_controls() -> Result<()> {
    let subject = Subject::new()?;
    for (body, expected) in [
        (include_str!("cases/native_error_controls.js"), "pass"),
        (include_str!("cases/native_error_controls_2.js"), "mismatch"),
        (
            include_str!("cases/native_error_controls_3.js"),
            "unsupported",
        ),
        (include_str!("cases/native_error_controls_4.js"), "mismatch"),
        (include_str!("cases/native_error_controls_5.js"), "mismatch"),
        (include_str!("cases/native_error_controls_6.js"), "mismatch"),
    ] {
        let actions = [
            Action {
                ordinal: 1,
                source: format!(include_str!("cases/search_method.js.in"), body = body),
                expected: Expected::Run,
            },
            Action {
                ordinal: 2,
                source: include_str!("cases/null_receiver.js").into(),
                expected: Expected::Native(ErrorKind::Type, "proof".into()),
            },
            Action {
                ordinal: 3,
                source: include_str!("cases/search_ax.js").into(),
                expected: Expected::Number(1),
            },
        ];
        let actual = sequence(&subject, &actions);
        if body.contains("'other'") {
            assert!(
                matches!(&actual, Outcome::Mismatch(trace) if trace.contains("post-failure #3=Ok(Number(1.0))"))
            );
        }
        assert!(
            matches!(
                (&actual, expected),
                (Outcome::Pass(_), "pass")
                    | (Outcome::Mismatch(_), "mismatch")
                    | (Outcome::Unsupported(_), "unsupported")
            ),
            "{body}: {actual:?}"
        );
    }
    Ok(())
}

/// Compare the exact cause, phase and code-point position. A guest throw
/// with the expected text or an unrelated early error cannot supply proof.
#[test]
fn literal_error_controls() -> Result<()> {
    const ATOM: &str =
        "Invalid regular expression literal: Invalid atom character at line 1, col 1";
    const QUANT: &str = "Invalid regular expression literal: Invalid quantifier at line 1, col 1";
    let subject = Subject::new()?;
    let valid = subject.script(include_str!("cases/escaped.js"))?;
    assert!(matches!(valid, Observed::Boolean(true)));
    let thrown = format!(include_str!("cases/throw_syntax.js.in"), ATOM = ATOM);
    for (source, expected, result) in [
        (
            include_str!("cases/literal_error_controls.raw.js"),
            ATOM,
            "pass",
        ),
        (
            include_str!("cases/literal_error_controls_2.raw.js"),
            QUANT,
            "pass",
        ),
        (
            include_str!("cases/literal_error_controls_3.raw.js"),
            QUANT,
            "pass",
        ),
        (
            include_str!("cases/literal_error_controls_4.raw.js"),
            QUANT,
            "pass",
        ),
        (
            include_str!("cases/literal_error_controls_2.raw.js"),
            ATOM,
            "mismatch",
        ),
        (
            include_str!("cases/literal_error_controls.raw.js"),
            QUANT,
            "mismatch",
        ),
        (
            include_str!("cases/literal_error_controls_5.raw.js"),
            ATOM,
            "mismatch",
        ),
        (
            &format!(
                include_str!("cases/literal_error_controls_6.js.in"),
                cr = '\r'
            ),
            ATOM,
            "mismatch",
        ),
        (
            include_str!("cases/literal_error_controls_7.raw.js"),
            ATOM,
            "mismatch",
        ),
        (
            include_str!("cases/literal_error_controls_8.raw.js"),
            QUANT,
            "mismatch",
        ),
        (
            include_str!("cases/literal_error_controls_9.raw.js"),
            ATOM,
            "unsupported",
        ),
        (
            include_str!("cases/literal_error_controls_10.raw.js"),
            QUANT,
            "unsupported",
        ),
        (
            include_str!("cases/literal_error_controls_11.raw.js"),
            QUANT,
            "unsupported",
        ),
        (
            include_str!("cases/literal_error_controls_12.raw.js"),
            ATOM,
            "unsupported",
        ),
        (
            include_str!("cases/literal_error_controls_13.raw.js"),
            ATOM,
            "unsupported",
        ),
        (
            include_str!("cases/literal_error_controls_14.raw.js"),
            ATOM,
            "mismatch",
        ),
        (thrown.as_str(), ATOM, "mismatch"),
        (
            &format!(include_str!("cases/mixed_terminators.js.in"), cr = '\r'),
            "Invalid regular expression literal: Invalid atom character at line 6, col 13",
            "pass",
        ),
    ] {
        let outcome = sequence(
            &subject,
            &[Action {
                ordinal: 1,
                source: source.into(),
                expected: Expected::Native(ErrorKind::Syntax, expected.into()),
            }],
        );
        assert!(
            matches!(
                (&outcome, result),
                (Outcome::Pass(_), "pass")
                    | (Outcome::Mismatch(_), "mismatch")
                    | (Outcome::Unsupported(_), "unsupported")
            ),
            "{source:?}: {outcome:?}"
        );
    }
    for offset in [0, 1, 3, usize::MAX] {
        let error = literal_message("é/", offset, Some(RegExpSyntax::AtomCharacter)).unwrap_err();
        assert!(matches!(error, Error::Setup(_)));
    }
    let limited = Subject::with_parse_work(4096)?;
    let oversized = Action {
        ordinal: 1,
        source: format!(
            include_str!("cases/literal_error_controls.js.in"),
            " ".repeat(4096)
        ),
        expected: Expected::Native(ErrorKind::Syntax, ATOM.into()),
    };
    assert!(matches!(
        sequence(&limited, &[oversized]),
        Outcome::Quota(_)
    ));
    Ok(())
}

/// A rejected script has no effects. Keep running later actions in the
/// original realm after a wrong message, without restoring credit.
#[test]
fn literal_failure_keeps_the_sequence() -> Result<()> {
    let subject = Subject::new()?;
    let actions = [
        Action {
            ordinal: 1,
            source: include_str!("cases/set_n.js").into(),
            expected: Expected::Run,
        },
        Action {
            ordinal: 2,
            source: include_str!("cases/invalid_quantifier.raw.js").into(),
            expected: Expected::Native(ErrorKind::Syntax, "wrong".into()),
        },
        Action {
            ordinal: 3,
            source: include_str!("cases/read_n.js").into(),
            expected: Expected::Number(7),
        },
    ];
    let outcome = sequence(&subject, &actions);
    assert!(
        matches!(outcome, Outcome::Mismatch(trace) if trace.contains("post-failure #3=Ok(Number(7.0))"))
    );
    Ok(())
}

/// A genuine later syntax diagnostic cannot make an earlier rejection
/// or queued assertion disappear at the common host's completion check.
#[test]
fn earlier_promise_failure_withholds_diagnostic_credit() -> Result<()> {
    let subject = Subject::new()?;
    for (script, terminal) in [
        (include_str!("cases/reject.js"), "UnhandledRejection"),
        (include_str!("cases/late_throw.js"), "ReadyJob"),
    ] {
        let actions = [
            Action {
                ordinal: 1,
                source: script.into(),
                expected: Expected::Run,
            },
            Action {
                ordinal: 2,
                source: include_str!("cases/literal_error_controls.raw.js").into(),
                expected: Expected::Native(
                    ErrorKind::Syntax,
                    "Invalid regular expression literal: Invalid atom character at line 1, col 1"
                        .into(),
                ),
            },
            Action {
                ordinal: 3,
                source: include_str!(
                    "cases/earlier_promise_failure_withholds_diagnostic_credit.raw.js"
                )
                .into(),
                expected: Expected::Native(
                    ErrorKind::Syntax,
                    "Invalid regular expression literal: Invalid quantifier at line 1, col 1"
                        .into(),
                ),
            },
        ];
        let result = sequence(&subject, &actions);
        assert!(
            matches!(&result, Outcome::Ambiguous(trace)
                if trace.contains(terminal)
                    && trace.matches("rendered=").count() == 2
                    && trace.contains(r#"withheld=Ok(Pass("complete"))"#)),
            "{result:?}"
        );
    }
    Ok(())
}
