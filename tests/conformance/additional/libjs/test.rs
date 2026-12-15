//! The `LibJS` Proxy, Iterator and computed-property profile. Each original
//! script runs once, including its top-level setup and every test callback.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::fs;
use std::path::Path;

use jillclimb_observations::{Outcome, Result};
use jillclimb_subject::{Code, CompileOptions, Grants, Observed, Session, Subject};

const INVENTORY: &str = include_str!("vendor/ladybird/assertions.tsv");
const RECORDER: &str = include_str!("recorder.js");
// The 16 original matchers used by the profile, with their four helpers.
// Their order and complete method bodies come from pinned test-common.js.
const METHODS: [&str; 20] = [
    "constructor",
    "get not",
    "toBe",
    "toHaveLength",
    "toBeInstanceOf",
    "toBeUndefined",
    "toBeTrue",
    "toBeFalse",
    "toEqual",
    "toThrow",
    "fail",
    "toThrowWithMessage",
    "toHaveConfigurableProperty",
    "toHaveEnumerableProperty",
    "toHaveWritableProperty",
    "toHaveValueProperty",
    "toHaveGetterProperty",
    "toHaveSetterProperty",
    "__doMatcher",
    "__expect",
];

struct Script {
    path: &'static str,
    source: String,
    tests: Vec<Test>,
}

impl Script {
    fn inventory(root: &Path) -> Result<Vec<Self>> {
        let mut scripts: Vec<Self> = Vec::new();
        for line in INVENTORY.lines() {
            let (id, rest) = line.split_once('\t').ok_or("missing LibJS id")?;
            let (path, label) = id.split_once("::").ok_or("missing LibJS path")?;
            let (suite, name) = label.split_once("::").ok_or("missing LibJS name")?;
            let (count, guard) = rest.split_once('\t').ok_or("missing matcher count")?;
            let matches = count.parse()?;
            if matches == 0 {
                return Err("expected a positive matcher count".into());
            }
            if scripts.last().is_none_or(|script| script.path != path) {
                scripts.push(Self {
                    path,
                    source: fs::read_to_string(root.join(path))?,
                    tests: Vec::new(),
                });
            }
            scripts.last_mut().unwrap().tests.push(Test {
                suite,
                name,
                matches,
                extra: extra_probe(guard)?,
            });
        }
        Ok(scripts)
    }

    fn evaluate(&self, subject: &Subject, setup: &Code) -> Vec<Outcome> {
        let grants = Grants {
            print: true,
            ..Grants::default()
        };
        let run = subject.run(grants, |session| {
            install_shell(session)?;
            let Observed::Object(close) = session.execute(setup)? else {
                return Err(jillclimb_subject::Error::Setup(
                    "missing LibJS recorder".into(),
                ));
            };
            session.script(&self.source)?;
            if !matches!(session.call(&close, &[])?, Observed::Boolean(true)) {
                return Err(jillclimb_subject::Error::Setup(
                    "open LibJS recorder".into(),
                ));
            }
            // Observe all work from the completed script. This cannot
            // supply a shell checkpoint required inside a test body.
            session.jobs()
        });
        let error = match run.result {
            Err(error) => Outcome::from(error),
            Ok(_) => {
                if let Ok(text) = String::from_utf16(&run.output)
                    && let Some(results) = self.results(subject, &text)
                {
                    return results;
                }
                Outcome::Ambiguous("incomplete or malformed LibJS registrations".into())
            }
        };
        // Preserve partial reports, but never credit a truncated script.
        vec![error.with_detail(&jillclimb_observations::text(&run.output)); self.tests.len()]
    }

    fn results(&self, subject: &Subject, text: &str) -> Option<Vec<Outcome>> {
        let mut rows = text.strip_suffix("\0\n")?.split("\0\n");
        let mut records = Vec::new();
        for test in &self.tests {
            records.push(test.record(rows.next()?)?);
        }
        if rows.next().is_some() {
            return None;
        }
        let missing = self.probe().and_then(|code| check(subject, &code));
        let mut outcomes = Vec::new();
        for (test, record) in self.tests.iter().zip(records) {
            let error = missing.clone().or_else(|| check(subject, test.extra?));
            outcomes.push(record.verdict(test.matches, error));
        }
        Some(outcomes)
    }

    // Existence probes prevent a missing method's TypeError from satisfying
    // a negative test. Run them in independent realms so no probe can modify
    // the file's prototypes, globals or budget.
    fn probe(&self) -> Option<String> {
        if let Some(intrinsic) = self.path.strip_prefix("builtins/Iterator/") {
            let method = intrinsic.strip_suffix(".js")?;
            if method == "Iterator.prototype.@@toStringTag" {
                return Some(
                    "typeof Iterator === 'function' && Symbol.toStringTag in Iterator.prototype"
                        .into(),
                );
            }
            return Some(format!(
                "typeof Iterator === 'function' && typeof {method} === 'function'"
            ));
        }
        match self.path {
            "builtins/Proxy/iterate-over-proxy.js" => Some(
                r"
                (() => {
                    let reads = 0, keys = '';
                    const proxy = new Proxy([123], { getOwnPropertyDescriptor(t, k) {
                        ++reads;
                        return Object.getOwnPropertyDescriptor(t, k);
                    }});
                    for (const k in proxy) keys += k;
                    return reads > 0 && keys === '0';
                })()"
                    .into(),
            ),
            "builtins/Proxy/Proxy.revocable.js" => {
                Some("typeof Proxy === 'function' && typeof Proxy.revocable === 'function'".into())
            }
            path if path.starts_with("builtins/Proxy/") => {
                Some("typeof Proxy === 'function'".into())
            }
            _ => None,
        }
    }
}

struct Test {
    suite: &'static str,
    name: &'static str,
    matches: usize,
    extra: Option<&'static str>,
}

impl Test {
    fn record<'a>(&self, row: &'a str) -> Option<Record<'a>> {
        let mut fields = row.split('\0');
        if fields.next()? != self.suite || fields.next()? != self.name {
            return None;
        }
        let status = fields.next()?;
        let requested = fields.next()?.parse().ok()?;
        let entered = fields.next()?.parse().ok()?;
        let returned = fields.next()?.parse().ok()?;
        let detail = fields.next()?;
        if fields.next().is_some() {
            return None;
        }
        let exception = match status {
            "return" if detail.is_empty() => None,
            "throw" => Some(detail),
            _ => return None,
        };
        Some(Record {
            requested,
            entered,
            returned,
            exception,
        })
    }
}

#[derive(Debug)]
struct Record<'a> {
    requested: usize,
    entered: usize,
    returned: usize,
    exception: Option<&'a str>,
}

impl Record<'_> {
    fn verdict(&self, expected: usize, missing: Option<Outcome>) -> Outcome {
        let detail = format!("expected {expected} matchers, {self:?}");
        if let Some(error) = missing {
            return error.with_detail(&detail);
        }
        if self.exception.is_some() {
            return Outcome::Mismatch(detail);
        }
        if [self.requested, self.entered, self.returned] != [expected; 3] {
            return Outcome::Ambiguous(detail);
        }
        Outcome::Pass(detail)
    }
}

fn install_shell(session: &Session<'_>) -> std::result::Result<(), jillclimb_subject::Error> {
    // Use a real error subclass for the shell's stack exhaustion. A
    // RangeError from another operation cannot satisfy its matcher.
    let Observed::Object(prototype) = session.script(
        "class InternalError extends Error {}\n\
         Object.defineProperty(InternalError.prototype, 'name', {value:'InternalError', writable:true, configurable:true});"
    )? else {
        return Err(jillclimb_subject::Error::Setup("missing stack error prototype".into()));
    };
    session.limit_calls(1024, Some(&prototype))?;
    session.install_iterator_shell()
}

fn check(subject: &Subject, probe: &str) -> Option<Outcome> {
    let run = subject.run(Grants::default(), |session| {
        install_shell(session)?;
        session.script(probe)
    });
    match run.result {
        Ok(Observed::Boolean(true)) => None,
        Ok(other) => Some(Outcome::Unsupported(format!(
            "prerequisite {probe:?} returned {other:?}"
        ))),
        Err(error) => Some(Outcome::from(error).with_detail(probe)),
    }
}

// Supplemental guards for broad exception matchers and LibJS-only facilities.
fn extra_probe(guard: &str) -> Result<Option<&'static str>> {
    let probe = match guard {
        "-" => return Ok(None),
        "jobs" => {
            r"(() => {
            let count = 0;
            Promise.resolve().then(() => ++count).then(() => ++count);
            runQueuedPromiseJobs();
            return count === 2;
        })()"
        }
        "jobs+detach" => {
            r"(() => {
                const bytes = new ArrayBuffer(1);
                Promise.resolve().then(() => detachArrayBuffer(bytes));
                runQueuedPromiseJobs();
                return bytes.detached;
            })()"
        }
        "InternalError" => {
            "new InternalError() instanceof Error && !(new RangeError() instanceof InternalError)"
        }
        "computed access" => {
            r"(() => {
            const sentinel = {};
            const key = { toString() { throw sentinel; } };
            try { 'foo'[key]; } catch (e) { return e === sentinel; }
            return false;
        })()"
        }
        "computed definition" => {
            r"(() => {
            const sentinel = {};
            const key = { toString() { throw sentinel; } };
            try { ({[key]: 1}); } catch (e) { return e === sentinel; }
            return false;
        })()"
        }
        "chunks" => "[1].values().chunks(1).next().value[0] === 1",
        "windows" => "[1].values().windows(1).next().value[0] === 1",
        "iterator tag setter" => {
            "typeof Object.getOwnPropertyDescriptor(Iterator.prototype, Symbol.toStringTag).set === 'function'"
        }
        "iterator constructor setter" => {
            "typeof Object.getOwnPropertyDescriptor(Iterator.prototype, 'constructor').set === 'function'"
        }
        "Iterator.from wrapper" => {
            r"(() => {
            const it = Iterator.from({ next() { return { value: 1, done: false }; } });
            const proto = Object.getPrototypeOf(it);
            return typeof proto.next === 'function' && typeof proto.return === 'function' &&
                proto.next.call(it).value === 1 && proto.return.call(it).done === true;
        })()"
        }
        "Map" => "typeof Map === 'function' && new Map([[1, 2]]).get(1) === 2",
        "generator.throw" => {
            r"(() => {
            function* probe() { try { yield 1; } catch (e) { return e; } }
            const g = probe();
            return typeof g.throw === 'function' && g.next().value === 1 && g.throw(2).value === 2;
        })()"
        }
        _ => return Err(format!("unrecognized LibJS prerequisite {guard:?}").into()),
    };
    Ok(Some(probe))
}

fn setup(subject: &Subject, root: &Path) -> Result<Code> {
    let common = fs::read_to_string(root.join("test-common.js"))?;
    let start = common
        .find("class ExpectationError extends Error")
        .ok_or("missing matcher definitions")?;
    let end = common
        .find("    // describe is able to lump")
        .ok_or("missing registration boundary")?;
    // The pinned file groups matchers in one regularly indented class.
    // Keep complete bodies, including inversion and diagnostic checks.
    // Omit unused shell helpers, JIT repetitions and wall-clock timing.
    let definitions = common.get(start..end).ok_or("invalid matcher boundaries")?;
    let (helpers, mut rest) = definitions
        .split_once("class Expector {")
        .ok_or("missing Expector class")?;
    let mut source = format!("var describe, test, expect;\n{helpers}class Expector {{");
    for name in METHODS {
        let start = rest
            .find(&format!("\n        {name}("))
            .ok_or_else(|| format!("missing LibJS method {name}"))?;
        let method = &rest[start..];
        let close = "\n        }\n";
        let end = method.find(close).ok_or("missing end of LibJS method")? + close.len();
        source.push_str(&method[..end]);
        rest = &method[end..];
    }
    source.push_str("    }\n");
    source.push_str(RECORDER);
    source.push_str("\n})();");
    subject
        .compile(&source, CompileOptions::default())
        .map_err(|e| format!("LibJS matcher setup: {e:?}").into())
}

/// Every named callback must register once in order in the original script
/// and complete its full source-derived matcher count through the public API.
#[test]
fn libjs() -> Result<()> {
    let root = jillclimb_observations::upstream()?.join("Tests/LibJS/Runtime");
    let scripts = Script::inventory(&root)?;
    let mut cases = Vec::new();
    for script in &scripts {
        for test in &script.tests {
            let id = format!("{}::{}::{}", script.path, test.suite, test.name);
            cases.push((id, script));
        }
    }
    let subject = Subject::new().map_err(|e| format!("{e:?}"))?;
    let harness = std::cell::OnceCell::new();
    jillclimb_observations::run_grouped(
        cases,
        |a, b| a.path == b.path,
        |group| match harness.get_or_init(|| setup(&subject, &root)) {
            Ok(code) => group[0].evaluate(&subject, code),
            Err(error) => vec![Outcome::Infrastructure(error.to_string()); group.len()],
        },
    )
}

/// Skipping, swallowing or inverting failures and omitting a matcher must
/// never satisfy a test. `LibJS` diagnostics require both class and substring.
#[test]
fn matcher_controls() -> Result<()> {
    let subject = Subject::new().map_err(|e| format!("{e:?}"))?;
    let root = jillclimb_observations::upstream()?.join("Tests/LibJS/Runtime");
    let setup = setup(&subject, &root)?;
    let mut script = Script {
        path: "controls",
        source: r"
            describe('controls', () => {
                test('valid', () => {
                    expect(NaN).toBe(NaN);
                    expect(-0).not.toBe(0);
                    expect({x: [1]}).toEqual({x: [1]});
                    expect(() => { throw new TypeError('a message'); }).toThrowWithMessage(TypeError, 'message');
                });
                test('skipped', () => { if (false) expect(1).toBe(1); });
                test('swallowed', () => { try { expect(1).toBe(2); } catch {} });
                test('missing', () => { try { expect(1).unknown(); } catch {} });
                test('wrong', () => expect([1]).toEqual([2]));
                test('absent', () => expect({}).not.toHaveGetterProperty('key'));
                test('class', () => expect(() => { throw new RangeError('msg'); }).toThrowWithMessage(TypeError, 'msg'));
                test('text', () => expect(() => { throw new TypeError('wrong'); }).toThrowWithMessage(TypeError, 'msg'));
                test('no throw', () => expect(() => {}).toThrowWithMessage(TypeError, 'msg'));
                test('prerequisite', () => expect(() => ({}).absent()).toThrow(TypeError));
            });
        ".into(),
        tests: Vec::new(),
    };
    for name in [
        "valid",
        "skipped",
        "swallowed",
        "missing",
        "wrong",
        "absent",
        "class",
        "text",
        "no throw",
        "prerequisite",
    ] {
        script.tests.push(Test {
            name,
            suite: "controls",
            matches: if name == "valid" { 4 } else { 1 },
            extra: (name == "prerequisite").then_some("typeof ({}).absent === 'function'"),
        });
    }
    let outcomes = script.evaluate(&subject, &setup);
    assert!(
        matches!(
            outcomes.as_slice(),
            [
                Outcome::Pass(_),
                Outcome::Ambiguous(_),
                Outcome::Ambiguous(_),
                Outcome::Ambiguous(_),
                Outcome::Mismatch(_),
                Outcome::Mismatch(_),
                Outcome::Mismatch(_),
                Outcome::Mismatch(_),
                Outcome::Mismatch(_),
                Outcome::Unsupported(_)
            ]
        ),
        "{outcomes:#?}"
    );
    Ok(())
}

/// Transcript truncation, duplicate registrations, wrong suites and unknown
/// status values invalidate a whole file, even when some callbacks passed.
#[test]
fn registration_controls() -> Result<()> {
    let subject = Subject::new().map_err(|e| format!("{e:?}"))?;
    let script = Script {
        path: "controls",
        source: String::new(),
        tests: vec![Test {
            suite: "group",
            name: "label",
            matches: 1,
            extra: None,
        }],
    };
    let row = ["group", "label", "return", "1", "1", "1", "", "\n"].join("\0");
    assert!(matches!(
        script.results(&subject, &row).unwrap().as_slice(),
        [Outcome::Pass(_)]
    ));
    for malformed in [
        row.trim_end().to_owned(),
        row.repeat(2),
        row.replace("group", "other"),
        row.replace("label", "unexpected"),
        row.replace("return", "skip"),
    ] {
        assert!(script.results(&subject, &malformed).is_none());
    }
    Ok(())
}

/// Execute work after all synchronous registrations. Only a clean
/// transcript and settled jobs without detached errors can earn credit.
#[test]
fn terminal_jobs() -> Result<()> {
    let subject = Subject::new().map_err(|e| format!("{e:?}"))?;
    let root = jillclimb_observations::upstream()?.join("Tests/LibJS/Runtime");
    let setup = setup(&subject, &root)?;
    let mut script = Script {
        path: "controls",
        source: String::new(),
        tests: vec![Test {
            suite: "__$$TOP_LEVEL$$__",
            name: "one",
            matches: 1,
            extra: None,
        }],
    };
    let prefix = "test('one', () => { let saved = expect(1); saved.toBe(1); ";
    for late in [
        "throw 1;",
        "print('extra');",
        "test('late', () => expect(0).toBe(0));",
        "try { expect(1).toBe(2); } catch {}",
        "try { saved.toBe(2); } catch {}",
        "print = () => {}; try { saved.toHaveGetterProperty('x'); } catch {}",
        "expect(1);",
    ] {
        script.source = format!("{prefix}Promise.resolve().then(() => {{ {late} }}); }});");
        let outcomes = script.evaluate(&subject, &setup);
        assert!(
            matches!(outcomes.as_slice(), [Outcome::Ambiguous(_)]),
            "{late} yielded {outcomes:?}"
        );
    }
    script.source =
        "Promise.resolve().then(() => test('one', () => { expect(1).toBe(1); }));".into();
    assert!(matches!(
        script.evaluate(&subject, &setup).as_slice(),
        [Outcome::Ambiguous(_)]
    ));
    for unobserved in [
        "new Promise(() => {})",
        "({ get then() { throw 1; } })",
        "() => 42",
    ] {
        script.source = format!("{prefix}return {unobserved}; }});");
        let outcomes = script.evaluate(&subject, &setup);
        assert!(
            matches!(outcomes.as_slice(), [Outcome::Ambiguous(detail)]
                if detail.contains("unverified callback return")),
            "unexpected callback completion {outcomes:?}"
        );
    }
    script.source = format!("{prefix}Promise.resolve().then(() => 1); return null; }});");
    assert!(matches!(
        script.evaluate(&subject, &setup).as_slice(),
        [Outcome::Pass(_)]
    ));
    script.tests[0].extra = extra_probe("jobs")?;
    assert!(matches!(
        script.evaluate(&subject, &setup).as_slice(),
        [Outcome::Pass(_)]
    ));
    script.tests[0].extra = Some("typeof ungrantedShellHelper === 'function'");
    assert!(matches!(
        script.evaluate(&subject, &setup).as_slice(),
        [Outcome::Unsupported(_)]
    ));
    Ok(())
}
