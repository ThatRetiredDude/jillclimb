//! Smoke test for the prebuilt JavaScript oracles.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::env;
use std::fmt::Write;
use std::process::Command;

/// Each oracle must reproduce the same seeded 32-bit sequence.
/// The engines have host access, so the input must be trusted.
#[test]
fn oracle_smoke_test() {
    let mut state = 0x57a9_0b6d_u32;
    let steps = 12;
    let program = format!(
        "let x = {state};
         for (let i = 0; i < {steps}; ++i) {{
             x ^= x << 13;
             x ^= x >>> 17;
             x ^= x << 5;
             console.log(x >>> 0);
         }}"
    );
    let mut expected = String::new();
    for _ in 0..steps {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        writeln!(expected, "{state}").unwrap();
    }

    for engine in ["NODE", "QJS", "BUN", "SPIDERMONKEY"] {
        let output = Command::new(env::var_os(engine).unwrap())
            .env_clear()
            .args(["-e", &program])
            .output()
            .unwrap();
        assert!(output.status.success(), "{engine} {output:?}");
        assert_eq!(output.stdout, expected.as_bytes(), "{engine}");
    }
}
