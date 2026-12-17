# Supplemental upstream tests

These 24 profiles measure separate operations. Report each numerator over its required cases, not the full inventory. Keep these results separate from the original six suites. A passing default run can include known failures.

## Run and inspect

Use the [repository toolchain](../../../AGENTS.md) from a clean checkout. Keep the exact commit, tree, policy, options and logs for both commands.

Use `Policy::permissive()` throughout upstream tests. All optional guest quotas, including memory and fuel, are unlimited. The policy grants no host capabilities. Supervise test processes externally with deadlines and memory limits. Size concurrency for the available RAM and leave room for the parent process. On timeout, host resource failure or crash, record the cause and withhold credit for every affected case. Restart the worker to continue with the remaining inputs.

```sh
git rev-parse HEAD HEAD^{tree}
bazel test -c opt --nocache_test_results //tests/conformance/additional:all_suites
bazel test -c opt --nocache_test_results //tests/conformance/additional:all_strict
```

For a single profile, use its package label and the explicit strict target. Both run the same host executable. Strict verdicts preserve the script or module goal and the source’s language mode. `--config=strict` also enables strict verdicts on the normal labels.

```sh
bazel test --nocache_test_results //tests/conformance/additional/acorn
bazel test --nocache_test_results //tests/conformance/additional/acorn:acorn_strict
```

Each isolated session has one [host deadline](../host/lib.rs) for compilation, fixture loading, execution, jobs and final checks. A separate replay or a fresh batch starts a new session. Standalone parsing, compilation and direct collation are also supervised. The host polls elapsed time through interpreter cancellation and denies credit for a late result. An expired request records a timeout. An outer Bazel timeout invalidates the shard if it cannot report every assigned case.

Each shard [launches one worker](profile_worker/lib.rs) under the [external process limits](../worker_limits/lib.rs). Both processes validate the complete inventory. Only the worker evaluates scored cases. The parent checks every reply against the requested IDs, requires the complete group and waits for the final worker checks. A group is one case, a numerical batch or all named tests in one Ladybird script. If the worker crashes, sends an invalid reply or exceeds the external deadline, the whole interrupted group loses credit. The parent records the cause, keeps any validated partial evidence, reaps the process and starts the next group in a fresh worker. A reported timeout or infrastructure fault also retires the worker after the group. Failed worker setup invalidates the remaining rows. Each worker's output is in `worker-<first ordinal>.log` beside the case report.

The double-conversion, TestFloat and Moment adapters batch independent vectors. If a call is interrupted, its row records the failure. Earlier results remain visible without credit unless the session completed its final checks. Only rows still awaiting their first call start a fresh session. A failed shared setup or final check gives the whole affected group zero credit.

Each test or shard writes `test.outputs/results.tsv` under its directory in `bazel-testlogs/tests/conformance/additional`. To locate outputs from a particular run, pass `--build_event_json_file` with a separate local path for each command. Use the test results in that file to collect every shard, including failures. Copy reports before rerunning a label. The raw build event file can include client environment variables and credentials. Keep it private. Share only reviewed options and test result fields.

- The fields are a zero-based ordinal, case ID, verdict, outcome and escaped observation. Combine a profile’s shards in ordinal order with one header. Compare both runs byte for byte.
- Check every ordinal once, with no gaps. Each package’s `BUILD.bazel` pins the count and the SHA-256 of the ordered UTF-8 IDs, each followed by one newline. Each test validates the whole inventory and its baseline before running the assigned cases.
- New profiles expect every case to pass. List exact bug IDs in `known_failures`. A legacy baseline can use `*` followed by `!id` entries for passing cases.
- `PASS` and `XPASS` record an observed pass. `XFAIL` and `FAIL` record a failed comparison, unsupported or ambiguous result, quota exhaustion or timeout. `XPASS` and `FAIL` fail both targets until the baseline is reviewed. Strict also fails on `XFAIL`. `ERROR` means infrastructure failure. Errors, crashes, skipped tests and missing observations invalidate the run.
- `IMPLEMENTATION_DETAIL` records an ungraded comparison. The outcome column still says `pass` or `mismatch`. Omit both from the numerator, denominator, misses and peer replays. Unsupported, ambiguous or interrupted work still fails the run.
- [Reviewed exceptions](../../../README.md#reviewed-conformance-exceptions) identify an exact mismatch and a reason in the Bazel declaration. Both modes record `EXCEPTION` and `CONFLICT` as raw misses. Only `INVALID_TEST`, with a merged upstream correction, excludes a reviewed mismatch from the score. All three retain their reasons in `exceptions.tsv`. An unsupported or interrupted observation cannot match a declaration.
- Shards with a disputed expectation also write `disputes.tsv`, keyed by case ID. It records the escaped observation, a reference and whether the dispute withheld a supported match. `results.tsv` already counts each dispute once. A withheld match is ambiguous. An existing miss or error retains its outcome.

Acorn and Test262 agree about `await` and `yield` in class field initializers. Both profiles check their original expectations. See [the open specification question](https://github.com/tc39/ecma262/issues/3333) and [jillclimb's behavior tests](../../suites/lower_class/test.rs). The SpiderMonkey profile likewise checks the original match and index assertions for [a search starting inside a surrogate pair](https://github.com/tc39/ecma262/issues/128).

The [subject host](subject/lib.rs) uses the [shared conformance settings](../host/lib.rs)
for guest limits, string compilation, time and entropy. The
[Duktape](duktape/BUILD.bazel) and [Hermes](hermes/BUILD.bazel) conflict
declarations record differences in JSON quoting and locale formatting.
Host allocation failure and incomplete execution earn no credit.

Five [LibJS proxy cases](libjs/vendor/ladybird/assertions.tsv) require
`InternalError` and a specific message. They remain ungraded as
`IMPLEMENTATION_DETAIL`. The missing constructor can prevent the matcher
from reaching the proxy operation. A separate [guest test](../../suites/error_conditions/test.rs)
checks that cyclic proxy reads, writes and membership tests throw `RangeError`.

Acorn and regexpp use the current grammar for every fixture. The
[Acorn](acorn/conflicts.tsv) and [regexpp](regexpp/conflicts.tsv) conflict
tables identify the earlier editions that reject syntax accepted today.

## Inventory

The counts below include ungraded cases. When refreshing a pin, list exact IDs in the profile's `implementation_details` if passing depends on engine-generated diagnostic text, including substrings or printed transcripts. Keep checks of error types, user-supplied messages and standard error formatting graded. Do not also list an ID as a known failure, dispute or exception.

Use the smallest independently graded unit: a named callback in [LibJS](libjs/BUILD.bazel), a sequence in [Boa](boa/BUILD.bazel), or a script in [ChakraCore](chakra/BUILD.bazel), [Duktape](duktape/BUILD.bazel), [Hermes](hermes/BUILD.bazel), [JavaScriptCore](jsc/BUILD.bazel) and [mjsunit](mjsunit/BUILD.bazel). When that unit mixes portable assertions with wording checks, cover the underlying behavior in [integration tests](../../suites/error_conditions) without depending on the text.

The linked manifests pin upstream revisions, file digests and notices. See each package’s manifest, runner, helpers and notes for the mapping, exclusions and negative controls. ECMAScript does not guarantee compatibility with every upstream diagnostic, historical syntax rule or release of locale data. Overlaps and unscored checks stay separate.

| # | Profile | Cases | Scope |
| ---: | --- | ---: | --- |
| 1 | [`jerry`](jerry/pins.MODULE.bazel) | 20 | JerryScript independent RegExp scripts |
| 2 | [`mjsunit`](mjsunit/pins.MODULE.bazel) | 22 | V8 ES6 iteration and generator scripts with mjsunit assertions |
| 3 | [`non262`](non262/pins.MODULE.bazel) | 4 | SpiderMonkey Unicode RegExp scripts |
| 4 | [`jsc`](jsc/pins.MODULE.bazel) | 54 | JavaScriptCore backreference and destructuring stress scripts |
| 5 | [`libjs`](libjs/pins.MODULE.bazel) | 362 | Ladybird Proxy, iterator and computed-property tests |
| 6 | [`quickjs_ng`](quickjs_ng/pins.MODULE.bazel) | 4 | QuickJS-NG portable scripts and modules |
| 7 | [`chakra`](chakra/pins.MODULE.bazel) | 48 | ChakraCore Array catalog entries with output baselines |
| 8 | [`duktape`](duktape/pins.MODULE.bazel) | 46 | Duktape JSON scripts with expected output |
| 9 | [`hermes`](hermes/pins.MODULE.bazel) | 39 | Hermes BigInt, destructuring and iterator closing with FileCheck |
| 10 | [`boa`](boa/pins.MODULE.bazel) | 39 | Boa Map and RegExp action sequences |
| 11 | [`acorn`](acorn/pins.MODULE.bazel) | 157 | Acorn class features in normal mode, compile acceptance only |
| 12 | [`regexpp`](regexpp/pins.MODULE.bazel) | 1,094 | regexpp literal acceptance, excluding Test262 |
| 13 | [`double_conversion`](double_conversion/pins.MODULE.bazel) | 300,000 | Google double-conversion binary64 shortest, fixed and precision formatting |
| 14 | [`ryu`](ryu/pins.MODULE.bazel) | 127 | Ryū D2sTest projected to JavaScript number spelling |
| 15 | [`fast_float`](fast_float/pins.MODULE.bazel) | 119 | fast_float JavaScript decimal token and prefix projections |
| 16 | [`testfloat`](testfloat/pins.MODULE.bazel) | 139,392 | Berkeley TestFloat generated comparison, level 1 binary64 addition, multiplication and division |
| 17 | [`go_big`](go_big/pins.MODULE.bazel) | 182 | Go math/big truncating division and bit operations |
| 18 | [`cldr`](cldr/pins.MODULE.bazel) | 5,489 | CLDR locale canonicalization, maximization and region-favoring minimization |
| 19 | [`uca`](uca/pins.MODULE.bazel) | 437,928 | Unicode 17 DUCET identical-strength order, non-ignorable and shifted |
| 20 | [`icu4c`](icu4c/pins.MODULE.bazel) | 6 | ICU4C lowercase and uppercase casing records |
| 21 | [`icu4x`](icu4x/pins.MODULE.bazel) | 8 | ICU4X plural categories and ECMA-402 ordering |
| 22 | [`formatjs`](formatjs/pins.MODULE.bazel) | 19 | FormatJS notation composition, with unscored sign-display comparisons |
| 23 | [`instant_addition`](instant_addition/pins.MODULE.bazel) | 10,472 | TC39 Temporal polyfill instant arithmetic snapshots |
| 24 | [`moment`](moment/pins.MODULE.bazel) | 431,870 | Moment Timezone 2026f local fields and offsets by zone |

For grading, run original JavaScript only in the interpreter. The [shared host](subject/lib.rs) exposes only the requested test services. Shell directives and downloaded harness sources have no authority to run host commands. Use the [host verdicts](observations/lib.rs) for accounting. The [report](../../../README.md#run-conformance-and-coverage) can replay selected misses in native shells with `--comparisons FILE`. Those private observations never affect grading.

- [SpiderMonkey](non262/pins.MODULE.bazel) and [JavaScriptCore](jsc/pins.MODULE.bazel) fetch originals for local testing. Keep the sources out of the checkout and evidence archives while redistribution rights are unresolved.
- [TestFloat](../../../build/testfloat/BUILD.bazel) documents the separate offline generator and frozen output hashes. The guest performs its own arithmetic. IEEE exception flags have no JavaScript equivalent.
- [Unicode collation](uca/test.rs) checks the root collation algorithm directly. An arbitrary `Intl.Collator` locale can have different ordering.
- [FormatJS](formatjs/README.md) records the zh-TW sign tables separately because Test262 already covers those cells. The report distinguishes the 52 original assertions and eight additional table entries.
