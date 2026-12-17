//! Exercise the report's parse-only probes on pinned upstream inputs.
#![forbid(unsafe_code)]
#![cfg(test)]

use anyhow::Result;
use jillclimb_engine::Engine;
use jillclimb_parser_peer::observe;

const ENGINES: [Engine; 3] = [Engine::V8, Engine::Jsc, Engine::SpiderMonkey];

/// A top-level return is a syntax error, but calling an unbound name
/// in an accepted block must never reach execution.
#[test]
fn script_goal() -> Result<()> {
    for engine in ENGINES {
        assert_eq!(observe("fail/8beaabe25ab7e0a8.js", engine)?, "SyntaxError");
        assert_eq!(observe("early/be7329119eaa3d47.js", engine)?, "accepted");
    }
    Ok(())
}

/// Only `SpiderMonkey` detects the tree difference between the two arrow bodies.
#[test]
fn paired_inputs() -> Result<()> {
    for engine in ENGINES {
        let result = observe("pass/0339fa95c78c11bd.js", engine)?;
        let expected = match engine {
            Engine::SpiderMonkey => "both accepted; trees differ",
            Engine::V8 | Engine::Jsc => "both accepted; trees not compared",
        };
        assert_eq!(result, expected);
    }
    assert_eq!(
        observe("pass/cb23f6635a581786.js", Engine::SpiderMonkey)?,
        "both accepted; same serialized trees"
    );
    Ok(())
}

/// Parse static imports without linking, and reject invalid exports.
#[test]
fn module_goal() -> Result<()> {
    for engine in ENGINES {
        assert_eq!(
            observe("fail/1b0b9bca042d4440.module.js", engine)?,
            "SyntaxError"
        );
        assert!(observe("pass/023e4178e1ad1a82.module.js", engine)?.starts_with("both accepted;"));
    }
    Ok(())
}

/// A malformed ID cannot read outside the pinned inputs or change the parse goal.
#[test]
fn reject_invalid_ids() {
    for id in [
        "early/../fail/8beaabe25ab7e0a8.js",
        "early/00acbf0c12170b0c.module.module.js",
        "pass-explicit/0339fa95c78c11bd.js",
    ] {
        observe(id, Engine::V8).unwrap_err();
    }
}
