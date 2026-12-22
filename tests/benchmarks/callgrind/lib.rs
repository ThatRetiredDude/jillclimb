//! Profile one checked workload per process with the pinned Linux loader and Callgrind.
#![forbid(unsafe_code)]

use std::env;
use std::error::Error;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use jillclimb_events::{Mode, Phase};

const SEARCH: [&str; 3] = ["--inhibit-cache", "--library-path", "./tools"];
const LAUNCHER: &str = "./tools/valgrind.bin";
const SAMPLE: &str = "./sample";

pub struct Profiler {
    mode: Mode,
    work: PathBuf,
    loader: PathBuf,
    report: File,
    profiles: PathBuf,
}

impl Profiler {
    /// Leave ordinary benchmark runs independent of the profiler and its libraries.
    pub fn from_env(output: &Path) -> Result<Option<Self>, Box<dyn Error>> {
        let Some(path) = env::var_os("JILLCLIMB_LOADER") else {
            return Ok(None);
        };
        let mut mode = match env::var_os("JILLCLIMB_SIMULATE") {
            None => Mode::Instructions,
            Some(value) if value == "1" => Mode::Simulate,
            Some(_) => return Err("unset JILLCLIMB_SIMULATE or set it to 1".into()),
        };
        if let Some(value) = env::var_os("JILLCLIMB_BUS") {
            if value != "1" {
                return Err("unset JILLCLIMB_BUS or set it to 1".into());
            }
            if mode == Mode::Simulate {
                return Err("select either bus events or cache simulation".into());
            }
            mode = Mode::Bus;
        }
        let loader = env::current_dir()?.join(path);
        let sample = env::current_dir()?.join(env::var("JILLCLIMB_SAMPLE")?);
        let work = PathBuf::from(env::var_os("TEST_TMPDIR").ok_or("missing TEST_TMPDIR")?)
            .join("callgrind");
        fs::create_dir(&work)?;
        // Bazel's absolute paths and the case name must not affect the client's
        // argv, environment size or initial heap layout.
        std::os::unix::fs::symlink(
            loader.parent().ok_or("missing tool directory")?,
            work.join("tools"),
        )?;
        std::os::unix::fs::symlink(sample, work.join("sample"))?;
        let profiles = output.join("profiles");
        fs::create_dir(&profiles)?;
        let mut report = File::create(output.join("callgrind.tsv"))?;
        writeln!(report, "suite\tcase\tphase\t{}", mode.events().join("\t"))?;
        let profiler = Self {
            mode,
            work,
            loader: Path::new("./tools").join(loader.file_name().ok_or("missing loader")?),
            report,
            profiles,
        };
        for exe in [LAUNCHER, SAMPLE] {
            let libs = profiler.command().args(["--list", exe]).output()?;
            if !libs.status.success() {
                return Err(format!(
                    "loader failed for {exe}: {}",
                    String::from_utf8_lossy(&libs.stderr)
                )
                .into());
            }
            for line in std::str::from_utf8(&libs.stdout)?.lines() {
                if !line.trim_start().starts_with("linux-vdso.so.")
                    && !line.contains(" => ./tools/")
                {
                    return Err(format!("unbundled library for {exe}: {line}").into());
                }
            }
        }
        Ok(Some(profiler))
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.loader);
        cmd.current_dir(&self.work)
            .env_clear()
            .env("VALGRIND_LIB", "./tools")
            .env("TZ", "UTC")
            .args(SEARCH);
        // Prefer generic libc copies over CPU-specific implementations.
        if cfg!(target_arch = "x86_64") {
            cmd.env(
                "GLIBC_TUNABLES",
                concat!(
                    "glibc.cpu.hwcaps=-AVX_Fast_Unaligned_Load,-AVX,-AVX2,-AVX512F,",
                    "-AVX512VL,-SSSE3,-SSE4_1,-SSE4_2,-ERMS,-Prefer_ERMS,-Prefer_FSRM:",
                    "glibc.cpu.x86_non_temporal_threshold=8388608",
                ),
            );
        } else {
            cmd.env("GLIBC_TUNABLES", "glibc.cpu.name=generic");
        }
        cmd
    }

    /// Publish both counters only after successful guest and profile validation.
    pub fn run(
        &mut self,
        suite: &str,
        name: &str,
        source: &str,
        assets: &[Vec<u8>],
    ) -> Result<(usize, usize), Box<dyn Error>> {
        let phases = [
            Phase::Compile,
            if assets.is_empty() {
                Phase::Execute
            } else {
                Phase::Wasm
            },
        ];
        for (index, bytes) in assets.iter().enumerate() {
            fs::write(self.work.join(format!("asset-{index}")), bytes)?;
        }
        self.collect(
            suite,
            name,
            source.as_bytes(),
            &assets.len().to_string(),
            &phases,
        )
    }

    /// A byte load has one measured phase. A module has two, with setup
    /// and observation outside both of the worker's collection boundaries.
    pub fn code_mode(
        &mut self,
        suite: &str,
        name: &str,
        input: &[u8],
        json: bool,
    ) -> Result<(usize, usize), Box<dyn Error>> {
        let (arg, phases): (_, &[_]) = if json {
            ("json", &[Phase::Json])
        } else {
            ("module", &[Phase::ModuleCompile, Phase::ModuleExecute])
        };
        self.collect(suite, name, input, arg, phases)
    }

    fn collect(
        &mut self,
        suite: &str,
        name: &str,
        input: &[u8],
        arg: &str,
        phases: &[Phase],
    ) -> Result<(usize, usize), Box<dyn Error>> {
        if name.is_empty()
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        {
            return Err("invalid profile name".into());
        }
        fs::write(self.work.join("source.js"), input)?;
        let mut cmd = self.command();
        cmd.args([
            LAUNCHER,
            "--command-line-only=yes",
            "--enable-debuginfod=no",
            "--vgdb=no",
            "--tool=callgrind",
            "--quiet",
            "--callgrind-out-file=out",
            "--collect-atstart=no",
        ]);
        // A shared wildcard avoids overwriting the per-symbol dump settings.
        let (worker, _) = phases[0].symbol().rsplit_once("::").unwrap();
        cmd.arg(format!("--toggle-collect={worker}::profile_*"));
        for phase in phases {
            cmd.arg(format!("--dump-after={}", phase.symbol()));
        }
        // A one-phase sample can follow a two-phase sample or a failed run.
        let extra = phases.len() + 1;
        for part in 1..=extra {
            let file = self.work.join(format!("out.{part}"));
            if file.try_exists()? {
                fs::remove_file(file)?;
            }
        }
        if self.mode == Mode::Bus {
            cmd.arg("--collect-bus=yes");
        }
        if self.mode == Mode::Simulate {
            cmd.args([
                "--cache-sim=yes",
                "--branch-sim=yes",
                "--I1=32768,8,64",
                "--D1=32768,8,64",
                "--LL=8388608,16,64",
            ]);
        }
        let result = cmd
            .arg(&self.loader)
            .args(SEARCH)
            .arg(SAMPLE)
            .arg(arg)
            .output()?;
        if !result.status.success() {
            return Err(format!(
                "{}: {}",
                result.status,
                String::from_utf8_lossy(&result.stderr)
            )
            .into());
        }
        let stdout = std::str::from_utf8(&result.stdout)?;
        let (fuel, bytes) = stdout
            .trim()
            .split_once(' ')
            .ok_or("missing sample result")?;
        let usage = (fuel.parse()?, bytes.parse()?);
        if self.work.join(format!("out.{extra}")).try_exists()? {
            return Err("unexpected extra phase".into());
        }
        let mut rows = String::new();
        for &phase in phases {
            use std::fmt::Write as _;
            let counts = self
                .mode
                .read(phase, &self.dump(phase))
                .map_err(|e| format!("{} profile: {e}", phase.name()))?;
            write!(rows, "{suite}\t{name}\t{}", phase.name())?;
            for count in counts {
                write!(rows, "\t{count}")?;
            }
            rows.push('\n');
        }
        for &phase in phases {
            fs::copy(
                self.dump(phase),
                self.profiles.join(format!("{name}.{}.out", phase.name())),
            )?;
        }
        self.report.write_all(rows.as_bytes())?;
        Ok(usage)
    }

    fn dump(&self, phase: Phase) -> PathBuf {
        self.work.join(format!("out.{}", phase.part()))
    }
}
