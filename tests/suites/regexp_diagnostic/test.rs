//! Capture resolution through the public compiler and intrinsic constructors.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_subject::{CompileOptions, Error, Goal, Observed, Subject};

/// The parser reports the literal's start even in unreachable code.
/// Legacy identity escapes and forward references remain valid.
#[test]
fn early_errors() {
    let engine = Subject::new().unwrap();
    for goal in [Goal::Script, Goal::Module] {
        let options = CompileOptions {
            goal,
            strict: false,
        };
        for source in [r"if (false) /(?:x)\1/u", r"if (false) /\k<missing>/v"] {
            assert!(matches!(
                engine.compile(source, options),
                Err(Error::Syntax(11))
            ));
        }
    }
    let result = engine.script(
        r"
        /\1/.test('\x01') && /\k<x>/.test('k<x>') &&
        /\1(a)/u.test('a') && /\k<same>(?<same>x)/v.test('x')
    ",
    );
    assert!(matches!(result, Ok(Observed::Boolean(true))), "{result:?}");
}

/// A failed recompile preserves all matcher slots and lastIndex.
/// Both entry points define a redacted own message without invoking guest code.
#[test]
fn intrinsic_error_and_unchanged_matcher() {
    let source = r"
        const S = SyntaxError;
        SyntaxError = function () { throw 1; };
        Object.defineProperty(S.prototype, 'message', {set(n) { throw 2; }});
        const re = /x/g;
        re.lastIndex = 1;
        let first, second;
        try { re.compile('(?i:x)(a)\\2', 'u'); } catch (e) { first = e; }
        try { new RegExp('\\k<privateName>', 'v'); } catch (e) { second = e; }
        const d = Object.getOwnPropertyDescriptor(first, 'message');
        first !== second && first instanceof S && second instanceof S &&
            first.message === 'invalid backreference' && second.message === first.message &&
            !d.enumerable && d.writable && d.configurable &&
            re.source === 'x' && re.flags === 'g' && re.lastIndex === 1 &&
            re.test('-x') && re.lastIndex === 2
    ";
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            let engine = Subject::new().unwrap();
            let result = engine.script(source);
            assert!(matches!(result, Ok(Observed::Boolean(true))), "{result:?}");
        })
        .unwrap()
        .join()
        .unwrap();
}
