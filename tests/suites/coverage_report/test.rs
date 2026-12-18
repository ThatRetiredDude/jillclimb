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
const REVIEW: &str = "tests/suites/compatibility/restore.txt";
const READER: &str = "fn read_snapshot(valid: bool) -> bool {
    if !valid {
        return false;
    }
    true
}";
const EXCLUSION: &str = "bytecode::read_snapshot 7aa95a5e52e046b6
  1:0 2 | The writer never emits an invalid record.";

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
        self.run_with(&[], code)
    }

    fn run_with(&self, options: &[&str], code: i32) -> String {
        let result = Command::new(env::var_os("REPORT").unwrap())
            .arg(&self.0)
            .arg(&self.0)
            .args(options)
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

    fn branches(&self, pairs: usize, hits: usize) {
        self.sample(2, 2);
        let total = pairs * 2;
        for file in ["coverage.lcov", "empty.lcov", "archive.lcov"] {
            let covered = if file == "coverage.lcov" { hits } else { 0 };
            let mut details = String::new();
            for index in 0..total {
                let count = if index < covered {
                    "1"
                } else if index / 2 * 2 < covered {
                    "0"
                } else {
                    "-"
                };
                writeln!(details, "BRDA:2,{},{index},{count}", index / 2).unwrap();
            }
            write!(details, "BRF:{total}\nBRH:{covered}").unwrap();
            let trace = fs::read_to_string(self.0.join(file)).unwrap();
            self.save(file, &trace.replace("BRF:0\nBRH:0", &details));
        }
        let report = fs::read_to_string(self.0.join("llvm-report.txt")).unwrap();
        let percent = 100.0 * hits as f64 / total as f64;
        let summary = format!(" {total} {} {percent:.2}%", total - hits);
        self.save("llvm-report.txt", &report.replace(" 0 0 -", &summary));
    }

    fn restore(name: &str) -> Self {
        let input = Self::new(name, 6);
        fs::create_dir_all(input.0.join("tests/suites/compatibility")).unwrap();
        input.save(LIB, &format!("#![no_std]\n{READER}\n"));
        input.save(REVIEW, EXCLUSION);
        for (path, hit, yes, no) in [
            ("restore.lcov", 1, "0", "1"),
            ("restore-empty.lcov", 0, "-", "-"),
        ] {
            input.save(
                path,
                &format!(
                    "SF:{LIB}\nFN:2,reader\nFNDA:{hit},reader\nFNF:1\nFNH:{hit}\n\
                 DA:2,{hit}\nDA:3,{hit}\nDA:4,0\nDA:6,{hit}\n\
                 BRDA:3,0,0,{yes}\nBRDA:3,0,1,{no}\nBRF:2\nBRH:{hit}\nLF:4\nLH:{}\nend_of_record\n",
                    hit * 3
                ),
            );
        }
        input
    }
}

/// The exact missed outcome matters, even when the total coverage is unchanged.
#[test]
fn restore_exclusions() {
    let input = Fixture::restore("restore");
    input.run_with(&["--restore"], 0);
    let profile = fs::read_to_string(input.0.join("restore.lcov")).unwrap();
    let swapped = profile.replace("0,0,0\nBRDA:3,0,1,1", "0,0,1\nBRDA:3,0,1,0");
    input.save("restore.lcov", &swapped);
    input.run_with(&["--restore"], 1);
    input.save("restore.lcov", &profile.replace("DA:6,1", "DA:6,0"));
    input.run_with(&["--restore"], 1);
    input.save("restore.lcov", &profile.replace("DA:4,0", "DA:4,1"));
    input.run_with(&["--restore"], 1);
    input.save("restore.lcov", &profile.replace("BRDA:3,0,1,1\n", ""));
    input.run_with(&["--restore"], 3);
}

/// A changed predicate or a missing reason invalidates a previous review.
#[test]
fn restore_review() {
    let input = Fixture::restore("review");
    let source = fs::read_to_string(input.0.join(LIB)).unwrap();
    input.save(LIB, &source.replace("!valid", "valid"));
    input.run_with(&["--restore"], 1);
    input.save(LIB, &source);
    input.save(
        REVIEW,
        "bytecode::read_snapshot 7aa95a5e52e046b6\n  1:0 2 | ",
    );
    input.run_with(&["--restore"], 3);
    input.save(REVIEW, &format!("{EXCLUSION}\n  2 | Duplicate reason"));
    input.run_with(&["--restore"], 3);
    input.save(REVIEW, "shared bytecode read_snapshot | Not a reader");
    input.run_with(&["--restore"], 3);
}

/// A new partially exercised helper or an entirely uncalled decoder cannot
/// disappear just because nobody added it to the inventory.
#[test]
fn restore_inventory() {
    let input = Fixture::restore("inventory");
    let source = fs::read_to_string(input.0.join(LIB)).unwrap();
    input.save(LIB, &source.replace("read_snapshot", "helper"));
    input.save(REVIEW, "");
    input.run_with(&["--restore"], 1);
    input.save(REVIEW, EXCLUSION);
    input.save(
        LIB,
        &format!("{source}fn read_more(input: &mut Decoder<H>) {{}}\n"),
    );
    input.run_with(&["--restore"], 3);
    input.save(LIB, &source);
    input.save("jillclimb/runtime/bytecode/new.rs", READER);
    input.run_with(&["--restore"], 3);
}

/// Derived readers require a review even when a variant or an entire type
/// never occurs in the corpus. A local validator is a reader too.
#[test]
fn derived_readers() {
    let input = Fixture::restore("derive");
    let source = fs::read_to_string(input.0.join(LIB)).unwrap();
    let item = "#[derive(Clone,\n    jillclimb_snapshot_derive::Snapshot)]\n\
                #[snapshot(validate)]\npub enum Mode {\n    A,\n    B,\n}\n";
    input.save(LIB, &format!("{source}{item}"));
    input.run_with(&["--restore"], 3);
    for (file, hits) in [("restore.lcov", 1), ("restore-empty.lcov", 0)] {
        let trace = fs::read_to_string(input.0.join(file))
            .unwrap()
            .replace("FNDA:", "FN:11,derived\nFNDA:")
            .replace("FNF:1", &format!("FNDA:{hits},derived\nFNF:2"))
            .replace("FNH:1", "FNH:2")
            .replace("LF:4", "LF:7")
            .replace("LH:3", "LH:6")
            .replace(
                "BRDA:3,0,0,",
                &format!("DA:11,{hits}\nDA:12,{hits}\nDA:13,{hits}\nBRDA:3,0,0,"),
            );
        input.save(file, &trace);
    }
    input.run_with(&["--restore"], 1);
    input.save(REVIEW, &format!("{EXCLUSION}\nbytecode::Mode"));
    input.run_with(&["--restore"], 0);
    let trace = fs::read_to_string(input.0.join("restore.lcov")).unwrap();
    input.save(
        "restore.lcov",
        &trace.replace("DA:13,1", "DA:13,0").replace("LH:6", "LH:5"),
    );
    input.run_with(&["--restore"], 1);
    input.save("jillclimb/runtime/bytecode/new.rs", item);
    input.run_with(&["--restore"], 3);
    input.save(
        "jillclimb/runtime/bytecode/new.rs",
        "fn validate_snapshot(&self) -> bool { true }",
    );
    input.run_with(&["--restore"], 3);
}

/// The panic link inputs require `no_std` but have no interpreter
/// coverage maps. The exception must not extend to other build sources.
#[test]
fn panic_link_inventory() {
    let input = Fixture::new("panic-link", 1);
    input.sample(1, 1);
    let probes = [
        "build/panic_check/controls/lib.rs",
        "build/panic_check/witness.rs",
        "build/panic_check/wasm_probe/lib.rs",
        "build/panic_check/bridge_probe/lib.rs",
    ];
    let mut tracked = format!("{LIB}\n{HOST}\n");
    for p in probes {
        fs::create_dir_all(input.0.join(p).parent().unwrap()).unwrap();
        input.save(p, "#![no_std]\n");
        writeln!(tracked, "{p}").unwrap();
    }
    input.save("tracked.txt", &tracked);
    assert!(!input.run(0).contains("panic_check"));
    input.save(probes[1], "fn hosted() {}\n");
    input.run(3);
    input.save(probes[1], "#![no_std]\n");
    input.save(
        "roots.txt",
        "//jillclimb/runtime/bytecode:lib.rs\n//build/panic_check:witness.rs\n",
    );
    input.run(3);
    input.save("roots.txt", "//jillclimb/runtime/bytecode:lib.rs\n");
    input.save("build/panic_check/other.rs", "#![no_std]\n");
    tracked.push_str("build/panic_check/other.rs\n");
    input.save("tracked.txt", &tracked);
    input.run(3);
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

/// A missed default method still fails its own library's gate when
/// another library supplies enough hits to put the aggregate above 99%.
#[test]
fn aggregate_cannot_hide_an_unexercised_body() {
    let fixture = Fixture::new("library_short", 200);
    fixture.sample(200, 200);
    let second = "jillclimb/runtime/provider/lib.rs";
    fs::create_dir_all(fixture.0.join(second).parent().unwrap()).unwrap();
    fixture.save(
        second,
        "#![no_std]\npub trait Service { fn ready(&self) -> bool { false } }\n",
    );
    fixture.save("tracked.txt", &format!("{LIB}\n{HOST}\n{second}\n"));
    fixture.save(
        "roots.txt",
        "//jillclimb/runtime/bytecode:lib.rs\n//jillclimb/runtime/provider:lib.rs\n",
    );
    for file in ["coverage.lcov", "empty.lcov", "archive.lcov"] {
        let mut trace = fs::read_to_string(fixture.0.join(file)).unwrap();
        writeln!(
            trace,
            "SF:{second}\nFN:2,ready\nFNDA:0,ready\nFNF:1\nFNH:0\n\
             DA:2,0\nBRF:0\nBRH:0\nLF:1\nLH:0\nend_of_record"
        )
        .unwrap();
        fixture.save(file, &trace);
    }
    fixture.save(
        "llvm-report.txt",
        &format!(
            "{HEADER}\n\
             bytecode/lib.rs 1 0 100% 1 0 100% 1 0 100% 200 0 100% 0 0 -\n\
             provider/lib.rs 1 1 0% 1 1 0% 1 1 0% 1 1 0% 0 0 -\n\
             TOTAL 2 1 50% 2 1 50% 2 1 50% 201 1 99.50% 0 0 -\n"
        ),
    );
    let output = fixture.run(1);
    assert!(output.contains(&format!("{second}\tshort\t2\t0\t1\t")));
    assert!(output.contains("TOTAL\tlibrary-short\t203\t200\t201\t"));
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
    let branches = fixture.run_with(&["--branches"], 1);
    assert!(branches.ends_with(&format!(
        "{LIB}\tshort\t1\t2\t3:0:1\t2\nTOTAL\tshort\t1\t2\t-\t2\n"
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

/// Signatures cannot account for a missing object. Bodies without a
/// mapping must also remain visible and block an otherwise perfect report.
#[test]
fn unidentified_objects_block_the_gate() {
    let fixture = Fixture::new("missing_object", 1);
    fixture.sample(1, 1);
    fixture.save(
        "roots.txt",
        "//jillclimb/runtime/bytecode:lib.rs\n//tests/suites/bytecode:lib.rs\n",
    );
    for source in [
        "pub trait Service { fn ready(&self); }",
        "pub trait Service { fn ready(&self) {} }",
        "pub fn unused<T>(value: T) -> T { value }",
    ] {
        fixture.save(HOST, &format!("#![no_std]\n{source}\n"));
        let output = fixture.run(2);
        assert!(output.contains(&format!("{HOST}\tunmapped\t2\t0\t0\t")));
        assert!(output.contains("TOTAL\tincomplete\t4\t1\t1\t"));
    }
    fixture.save("declarations.sha256", "empty\n");
    fixture.run(3);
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

/// The compiler can report every mapped line hit without supplying a single
/// branch counter. Keep the line report and withhold the branch result.
#[test]
fn branch_maps_are_independent_of_executable_lines() {
    let fixture = Fixture::new("no_branches", 2);
    fixture.sample(2, 2);
    assert!(fixture.run(0).contains("TOTAL\tabove\t3\t2\t2\t"));
    let output = fixture.run_with(&["--branches"], 2);
    assert!(output.contains(&format!("{LIB}\tno-branch-data\t0\t0\t-\t0\n")));
    assert!(output.ends_with("TOTAL\tincomplete\t0\t0\t-\t0\n"));
    fixture.run_with(&["--branch"], 3);
}

/// A zero outcome on an entered decision and both sides of an unentered
/// decision are misses. Compare strict ratios without display rounding.
#[test]
fn branch_threshold_and_missed_outcomes() {
    let fixture = Fixture::new("threshold", 2);
    fixture.branches(50, 99);
    let output = fixture.run_with(&["--branches"], 1);
    assert!(output.contains(&format!("{LIB}\tshort\t99\t100\t2:49:99\t100\n")));
    assert!(output.ends_with("TOTAL\tshort\t99\t100\t-\t100\n"));
    fixture.branches(201, 398);
    let output = fixture.run_with(&["--branches"], 0);
    assert!(output.contains("398\t402\t2:199:398,2:199:399,2:200:400,2:200:401\t402\n"));
    assert!(output.ends_with("TOTAL\tabove\t398\t402\t-\t402\n"));
}

/// A passing aggregate cannot mask an unentered decision in another library.
#[test]
fn every_library_must_meet_the_branch_target() {
    let fixture = Fixture::new("branch_libraries", 2);
    fixture.branches(100, 200);
    let second = "jillclimb/runtime/provider/lib.rs";
    fs::create_dir_all(fixture.0.join(second).parent().unwrap()).unwrap();
    fixture.save(
        second,
        "#![no_std]\npub fn sign(v: i8) -> i8 { if v < 0 { -1 } else { 1 } }\n",
    );
    fixture.save("tracked.txt", &format!("{LIB}\n{second}\n"));
    fixture.save(
        "roots.txt",
        "//jillclimb/runtime/bytecode:lib.rs\n//jillclimb/runtime/provider:lib.rs\n",
    );
    for file in ["coverage.lcov", "empty.lcov", "archive.lcov"] {
        let mut trace = fs::read_to_string(fixture.0.join(file)).unwrap();
        writeln!(
            trace,
            "SF:{second}\nFN:2,sign\nFNDA:0,sign\nFNF:1\nFNH:0\nDA:2,0\n\
             BRDA:2,0,0,-\nBRDA:2,0,1,-\nBRF:2\nBRH:0\nLF:1\nLH:0\nend_of_record"
        )
        .unwrap();
        fixture.save(file, &trace);
    }
    fixture.save(
        "llvm-report.txt",
        &format!(
            "{HEADER}\n\
             bytecode/lib.rs 1 0 100% 1 0 100% 1 0 100% 2 0 100% 200 0 100%\n\
             provider/lib.rs 1 1 0% 1 1 0% 1 1 0% 1 1 0% 2 2 0%\n\
             TOTAL 2 1 50% 2 1 50% 2 1 50% 3 1 66.67% 202 2 99.01%\n"
        ),
    );
    let output = fixture.run_with(&["--branches"], 1);
    assert!(output.contains(&format!("{second}\tshort\t0\t2\t2:0:0,2:0:1\t2\n")));
    assert!(output.ends_with("TOTAL\tlibrary-short\t200\t202\t-\t202\n"));
}

/// Neither grouped summary counts nor a linked-only map prove how many
/// outcomes the interpreter archive contains.
#[test]
fn unresolved_branch_counts_are_incomplete() {
    let fixture = Fixture::new("grouped_branches", 2);
    fixture.branches(1, 2);
    let summary = fs::read_to_string(fixture.0.join("llvm-report.txt")).unwrap();
    fixture.branches(2, 4);
    fixture.save("llvm-report.txt", &summary);
    for file in ["coverage.lcov", "empty.lcov", "archive.lcov"] {
        let trace = fs::read_to_string(fixture.0.join(file)).unwrap();
        fixture.save(
            file,
            &trace.replace("BRF:4", "BRF:2").replace("BRH:4", "BRH:2"),
        );
    }
    let output = fixture.run_with(&["--branches"], 2);
    assert!(output.contains(&format!("{LIB}\tambiguous\t4\t4\t-\t4\n")));
    let grouped = fs::read_to_string(fixture.0.join("archive.lcov")).unwrap();
    fixture.branches(2, 4);
    fixture.save("archive.lcov", &grouped);
    assert_eq!(fixture.run_with(&["--branches"], 2), output);

    fixture.sample(2, 2);
    let archive = fs::read_to_string(fixture.0.join("archive.lcov")).unwrap();
    fixture.branches(1, 2);
    fixture.save("archive.lcov", &archive);
    let output = fixture.run_with(&["--branches"], 2);
    assert!(output.contains(&format!("{LIB}\tarchive-unmapped\t2\t2\t-\t0\n")));
}

/// Paired identities, hit counts and the archive baseline must agree even
/// when the combined profile and empty export lose the same decision.
#[test]
fn reject_inconsistent_branch_evidence() {
    let fixture = Fixture::new("branch_controls", 2);
    fixture.branches(2, 1);
    for (file, original, replacement) in [
        ("coverage.lcov", "BRDA:2,0,1,0", "BRDA:2,0,1,1"),
        ("coverage.lcov", "BRDA:2,0,1,0", "BRDA:2,0,1,-"),
        ("coverage.lcov", "BRDA:2,1,2,-", "BRDA:2,0,0,-"),
        ("coverage.lcov", "BRDA:2,1,3,-\n", ""),
        ("empty.lcov", "BRDA:2,1,2,-", "BRDA:2,1,2,0"),
        ("archive.lcov", "BRDA:2,", "BRDA:3,"),
    ] {
        let data = fs::read_to_string(fixture.0.join(file)).unwrap();
        assert!(data.contains(original));
        fixture.save(file, &data.replace(original, replacement));
        fixture.run_with(&["--branches"], 3);
        fixture.save(file, &data);
    }
    fixture.branches(2, 4);
    let archive = fs::read_to_string(fixture.0.join("archive.lcov")).unwrap();
    fixture.branches(1, 2);
    fixture.save("archive.lcov", &archive);
    fixture.run_with(&["--branches"], 3);
}

/// LLVM unifies complementary outcomes across instantiations but reports the
/// best single instantiation in BRH. The ordinary line report remains valid.
#[test]
fn complementary_branches_differ_from_group_maximum() {
    let fixture = Fixture::new("split", 2);
    for (file, n, count) in [
        ("coverage.lcov", 1, "1"),
        ("empty.lcov", 0, "-"),
        ("archive.lcov", 0, "-"),
    ] {
        fixture.save(
            file,
            &format!(
                "SF:{LIB}\nFN:2,left\nFN:2,right\nFNDA:{n},left\nFNDA:{n},right\nFNF:1\nFNH:{n}\n\
                 DA:2,{both}\nDA:3,{both}\nBRDA:3,0,0,{count}\nBRDA:3,0,1,{count}\n\
                 BRF:2\nBRH:{n}\nLF:2\nLH:{both}\nend_of_record\n",
                both = n * 2,
            ),
        );
    }
    let counts = "1 0 100% 1 0 100% 2 0 100% 2 0 100% 2 1 50%";
    fixture.save(
        "llvm-report.txt",
        &format!("{HEADER}\n---\nlib.rs {counts}\n---\nTOTAL {counts}\n"),
    );
    assert!(
        fixture
            .run(0)
            .contains("TOTAL\tabove\t3\t2\t2\t2\t2\t1\t1\t1\t1\t2\t2\t1\t2\t")
    );
    let output = fixture.run_with(&["--branches"], 2);
    assert!(output.contains(&format!("{LIB}\tambiguous\t2\t2\t-\t2\n")));
    assert!(output.ends_with("TOTAL\tincomplete\t2\t2\t-\t2\n"));
}

/// An outcome without its line mapping, even in the archive alone, must
/// block branch credit while keeping independent line counts visible.
#[test]
fn unresolved_branches_without_mapped_lines() {
    let fixture = Fixture::new("orphan", 2);
    fixture.branches(1, 2);
    let check = || {
        assert!(fixture.run(0).contains("TOTAL\tabove\t3\t2\t2\t"));
        let output = fixture.run_with(&["--branches"], 2);
        assert!(output.contains(&format!("{LIB}\tbranch-line-unmapped\t2\t2\t-\t2\n")));
        assert!(output.ends_with("TOTAL\tincomplete\t2\t2\t-\t2\n"));
    };
    let archive = fs::read_to_string(fixture.0.join("archive.lcov")).unwrap();
    fixture.save(
        "archive.lcov",
        &archive.replace("DA:2,0\n", "").replace("LF:2", "LF:1"),
    );
    check();
    fixture.branches(1, 2);
    for file in ["coverage.lcov", "empty.lcov", "archive.lcov"] {
        let data = fs::read_to_string(fixture.0.join(file)).unwrap();
        fixture.save(file, &data.replace("BRDA:2,", "BRDA:1,"));
    }
    check();
}

/// A multiline Rust pattern can start a decision on a line without DA.
/// Keep even unentered pairs and list both unresolved outcomes.
#[test]
fn multiline_pattern_keeps_its_mapped_lines() {
    let fixture = Fixture::new("pattern", 5);
    fixture.save(
        LIB,
        "#![no_std]\npub fn first(x: &[i8]) -> i8 {\n    let [\n        n, ..\n    ] = x else { return 0 };\n    *n }\n",
    );
    let trace = format!(
        "SF:{LIB}\nFN:2,first\nFNDA:0,first\nFNF:1\nFNH:0\nDA:2,0\nDA:4,0\nDA:5,0\nDA:6,0\n\
         BRDA:3,0,0,-\nBRDA:3,0,1,-\nBRF:2\nBRH:0\nLF:4\nLH:0\nend_of_record\n"
    );
    for file in ["coverage.lcov", "empty.lcov", "archive.lcov"] {
        fixture.save(file, &trace);
    }
    let counts = "1 1 0% 1 1 0% 1 1 0% 4 4 0% 2 2 0%";
    fixture.save(
        "llvm-report.txt",
        &format!("{HEADER}\n---\nlib.rs {counts}\n---\nTOTAL {counts}\n"),
    );
    assert!(fixture.run(1).contains("TOTAL\tshort\t6\t0\t4\t"));
    let output = fixture.run_with(&["--branches"], 2);
    assert!(output.contains(&format!(
        "{LIB}\tbranch-line-unmapped\t0\t2\t3:0:0,3:0:1\t2\n"
    )));
    assert!(output.ends_with("TOTAL\tincomplete\t0\t2\t-\t2\n"));
}

/// Unexplained positive outcomes cannot clear the branch gate, even when
/// the branch summaries and the report agree on every outcome.
#[test]
fn branch_hits_need_execution_evidence() {
    let fixture = Fixture::new("idle", 2);
    fixture.branches(1, 2);
    let live = fs::read_to_string(fixture.0.join("coverage.lcov")).unwrap();
    let partial = live.replace("DA:2,1\n", "DA:2,0\n").replace("LH:2", "LH:1");
    for (data, counts) in [
        (partial.clone(), "1 0 100% 1 0 100% 1 0 100% 2 1 50%"),
        (
            partial
                .replace("DA:3,1", "DA:3,0")
                .replace("LH:1", "LH:0")
                .replace("FNDA:1", "FNDA:0")
                .replace("FNH:1", "FNH:0"),
            "1 1 0% 1 1 0% 1 1 0% 2 2 0%",
        ),
        (live, "1 1 0% 1 0 100% 1 0 100% 2 0 100%"),
    ] {
        fixture.save("coverage.lcov", &data);
        let row = format!("{counts} 2 0 100%");
        fixture.save(
            "llvm-report.txt",
            &format!("{HEADER}\n---\nlib.rs {row}\n---\nTOTAL {row}\n"),
        );
        assert!(
            fixture
                .run_with(&["--branches"], 2)
                .contains(&format!("{LIB}\tambiguous\t"))
        );
    }
}

/// Match the pinned exporter's unsigned counters and source ordering.
#[test]
fn reject_noncanonical_branch_records() {
    let fixture = Fixture::new("encoding", 2);
    fixture.branches(2, 4);
    let live = fs::read_to_string(fixture.0.join("coverage.lcov")).unwrap();
    for invalid in ["+1", "01", "4294967296"] {
        fixture.save(
            "coverage.lcov",
            &live.replace("BRDA:2,0,0,1", &format!("BRDA:2,0,0,{invalid}")),
        );
        fixture.run_with(&["--branches"], 3);
    }
    fixture.branches(2, 4);
    for file in ["coverage.lcov", "empty.lcov", "archive.lcov"] {
        let data = fs::read_to_string(fixture.0.join(file)).unwrap();
        let reversed = data
            .replace("BRDA:2,0,", "BRDA:3,0,")
            .replace("BRDA:2,1,2,", "BRDA:2,0,0,")
            .replace("BRDA:2,1,3,", "BRDA:2,0,1,");
        fixture.save(file, &reversed);
    }
    fixture.run_with(&["--branches"], 3);
}
