//! Synthetic LLVM records exercise the reporting boundary independently of
//! the instrumented runtime. No generated counts enter real coverage reports.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::env;
use std::fmt::Write;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

const HEADER: &str = "Filename Regions Missed Regions Cover Functions Missed Functions Executed \
    Instantiations Missed Insts. Executed Lines Missed Lines Cover Branches Missed Branches Cover";
const LIB: &str = "jillclimb/runtime/bytecode/lib.rs";
const HOST: &str = "tests/suites/bytecode/lib.rs";

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str, size: usize) -> Self {
        let fixture = Self(PathBuf::from(env::var_os("TEST_TMPDIR").unwrap()).join(name));
        for file in [LIB, HOST] {
            fs::create_dir_all(fixture.0.join(file).parent().unwrap()).unwrap();
        }
        fixture.save(LIB, &format!("#![no_std]\n{}", "\n".repeat(size)));
        fixture.save(HOST, "fn main() {}\n");
        fixture.save("tracked.txt", &format!("{LIB}\n{HOST}\n"));
        fixture.save("roots.txt", "//jillclimb/runtime/bytecode:lib.rs\n");
        fixture
    }

    fn save(&self, name: &str, text: &str) {
        fs::write(self.0.join(name), text).unwrap();
    }

    fn run(&self, code: i32) -> String {
        let result = Command::new(env::var_os("REPORT").unwrap())
            .arg(&self.0)
            .arg(&self.0)
            .output()
            .unwrap();
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert_eq!(result.status.code(), Some(code), "{stderr}");
        if code == 3 {
            assert!(result.stdout.is_empty(), "invalid input published coverage");
            assert!(stderr.contains("cannot evaluate coverage"));
        }
        String::from_utf8(result.stdout).unwrap()
    }

    fn sample(&self, size: usize, hits: usize) {
        for (file, covered) in [("coverage.lcov", hits), ("empty.lcov", 0)] {
            let executed = usize::from(covered > 0);
            let mut trace = format!("SF:{LIB}\nFN:2,f\nFNDA:{executed},f\nFNF:1\nFNH:{executed}\n");
            for i in 0..size {
                writeln!(trace, "DA:{},{}", i + 2, usize::from(i < covered)).unwrap();
            }
            writeln!(
                trace,
                "BRF:0\nBRH:0\nLF:{size}\nLH:{covered}\nend_of_record"
            )
            .unwrap();
            self.save(file, &trace);
            if file == "empty.lcov" {
                self.save("archive.lcov", &trace);
            }
        }
        let percent = 100.0 * hits as f64 / size as f64;
        let counts = format!(
            "1 0 100.00% 1 0 100.00% 1 0 100.00% {size} {} {percent:.2}% 0 0 -",
            size - hits
        );
        self.save(
            "llvm-report.txt",
            &format!("{HEADER}\n---\nlib.rs {counts}\n---\nTOTAL {counts}\n"),
        );
    }
}

/// Exactly 99% must fail. 199/201 must pass even though both round to 99.00%.
#[test]
fn strict_threshold() {
    for (hits, size, exit, state) in [(99, 100, 1, "short"), (199, 201, 0, "above")] {
        let input = Fixture::new(&format!("exact{hits}"), size);
        input.sample(size, hits);
        let output = input.run(exit);
        assert!(output.contains(&format!("TOTAL\t{state}\t{}\t{hits}\t{size}\t", size + 1)));
    }
}

/// The report keeps grouped instantiation metrics, excludes the host by exact
/// path, and separates unmapped ranges from misses.
#[test]
fn complementary_hits_and_overlapping_lines() {
    let fixture = Fixture::new("groups", 7);
    for (file, n) in [("coverage.lcov", 1), ("empty.lcov", 0)] {
        let (taken, missed) = if n == 1 { ("1", "0") } else { ("-", "-") };
        let data = format!(
            "SF:{LIB}\nFN:2,f1\nFN:2,f2\nFN:5,unused\n\
            FNDA:{n},f1\nFNDA:{n},f2\nFNDA:0,unused\nFNF:2\nFNH:{n}\n\
            DA:2,{n}\nDA:3,{n}\nDA:4,{n}\nDA:5,0\nDA:6,0\nDA:8,0\n\
            BRDA:3,0,0,{taken}\nBRDA:3,0,1,{missed}\nBRF:2\nBRH:{n}\n\
            LF:7\nLH:{}\nend_of_record\n\
            SF:{HOST}\nFN:1,main\nFNDA:{n},main\nFNF:1\nFNH:{n}\n\
            DA:1,{n}\nBRF:0\nBRH:0\nLF:1\nLH:{n}\nend_of_record\n",
            n * 2
        );
        fixture.save(file, &data);
        if n == 0 {
            let (archive, _) = data.split_once(&format!("SF:{HOST}")).unwrap();
            fixture.save("archive.lcov", archive);
        }
    }
    fixture.save(
        "llvm-report.txt",
        &format!(
            "{HEADER}\n\
        {LIB} 5 3 40% 2 1 50% 3 1 66.67% 7 5 28.57% 2 1 50%\n\
        {HOST} 1 0 100% 1 0 100% 1 0 100% 1 0 100% 0 0 -\n\
        TOTAL 6 3 50% 3 1 66.67% 4 1 75% 8 5 37.50% 2 1 50%\n"
        ),
    );
    let output = fixture.run(1);
    let counts = "short\t8\t3\t6\t2\t7\t2\t5\t1\t2\t2\t3\t1\t2";
    assert!(output.ends_with(&format!(
        "{LIB}\t{counts}\t5-6,8\t1,7\t6\nTOTAL\t{counts}\t-\t-\t6\n"
    )));
}

/// A missing source mapping blocks the gate even when every mapped line ran.
#[test]
fn unlinked_source_blocks_the_gate() {
    let fixture = Fixture::new("missing", 1);
    fixture.sample(1, 1);
    fixture.save(HOST, "#![no_std]\nfn unused() {}\n");
    fixture.save(
        "roots.txt",
        "//jillclimb/runtime/bytecode:lib.rs\n//tests/suites/bytecode:lib.rs\n",
    );
    let output = fixture.run(2);
    assert!(output.contains(&format!("{HOST}\tunmapped\t2\t0\t0\t")));
    assert!(output.contains("TOTAL\tincomplete\t4\t1\t1\t"));
}

/// Dropped misses, alias collisions, truncated rows, and fake control hits
/// cannot become valid evidence by rounding, filtering or summary fallback.
#[test]
fn reject_damaged_evidence() {
    let fixture = Fixture::new("controls", 2);
    fixture.sample(2, 1);
    for (file, search, replacement) in [
        ("coverage.lcov", "DA:3,0\n", ""),
        ("coverage.lcov", "DA:2,1", "DA:2,-1"),
        ("coverage.lcov", "FNDA:1,f", "FNDA:1,g"),
        ("coverage.lcov", "end_of_record\n", ""),
        ("empty.lcov", "DA:2,0", "DA:2,1"),
        ("empty.lcov", "LF:2", "LF:1"),
        ("archive.lcov", "FNDA:0,f", "FNDA:1,f"),
        ("archive.lcov", "FN:2,f", "FN:3,f"),
        ("archive.lcov", LIB, HOST),
        ("llvm-report.txt", "TOTAL", "lib.rs"),
        ("llvm-report.txt", "2 1 50.00%", "2 0 100.00%"),
        ("llvm-report.txt", "50.00%", "NaN%"),
        ("tracked.txt", LIB, "../escape.rs"),
        ("tracked.txt", HOST, LIB),
        ("roots.txt", "//jillclimb/runtime", "//tests/suites"),
    ] {
        let original = fs::read_to_string(fixture.0.join(file)).unwrap();
        assert!(original.contains(search));
        fixture.save(file, &original.replace(search, replacement));
        fixture.run(3);
        fixture.save(file, &original);
    }
    for file in ["coverage.lcov", "empty.lcov"] {
        let original = fs::read_to_string(fixture.0.join(file)).unwrap();
        fixture.save(file, &original.replace("DA:3,0", "DA:2,0"));
    }
    fixture.run(3);
}

/// Losing a miss from both combined exports must still fail against the
/// archive. An omitted archive blocks the gate even at 100% observed hits.
#[test]
fn archived_code_remains_in_the_denominator() {
    let fixture = Fixture::new("archive", 2);
    fixture.sample(2, 1);
    for file in ["coverage.lcov", "empty.lcov"] {
        let data = fs::read_to_string(fixture.0.join(file)).unwrap();
        fixture.save(file, &data.replace("DA:3,0\n", ""));
    }
    fixture.run(3);
    fixture.sample(2, 2);
    fixture.save("archive.lcov", "");
    let output = fixture.run(2);
    assert!(output.contains(&format!("{LIB}\tarchive-unmapped\t3\t2\t2\t")));
    assert!(output.contains("TOTAL\tincomplete\t3\t2\t2\t"));
}

/// Executable lines introduced by host instantiations extend the archive
/// baseline. Their misses remain visible and can make the threshold fail.
#[test]
fn host_instantiations_can_add_misses() {
    let fixture = Fixture::new("instances", 2);
    fixture.sample(1, 1);
    let archive = fs::read_to_string(fixture.0.join("archive.lcov")).unwrap();
    fixture.sample(2, 1);
    fixture.save("archive.lcov", &archive);
    let output = fixture.run(1);
    assert!(output.contains(&format!("{LIB}\tshort\t3\t1\t2\t")));
    assert!(output.contains("\t3\t1\t1\nTOTAL\tshort\t3\t1\t2\t"));
    assert!(output.ends_with("\t-\t-\t1\n"));
}
