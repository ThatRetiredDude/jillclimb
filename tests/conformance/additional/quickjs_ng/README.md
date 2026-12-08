# QuickJS-NG portable classic regression files

This profile covers the portable language tests among the 16 top-level
`tests/test_*.js` files at [6ec2310](https://github.com/quickjs-ng/quickjs/tree/6ec23107805f2bec02cd06d70eceee037c6095b9/tests).
Each whole file counts once. [The upstream configuration](https://github.com/quickjs-ng/quickjs/blob/6ec23107805f2bec02cd06d70eceee037c6095b9/tests.conf),
the [MIT license with all copyright notices](https://github.com/quickjs-ng/quickjs/blob/6ec23107805f2bec02cd06d70eceee037c6095b9/LICENSE),
the four tests and both fixtures are pinned by SHA-256 in
[pins.MODULE.bazel](pins.MODULE.bazel). Only Jillclimb runs the guest source.

| Case in upstream `tests/` | Goal | Grants or imports | Calls to `assert` |
| --- | --- | --- | ---: |
| test_bigint.js | Module | ./assert.js | 4,113 |
| test_closure.js | Sloppy script | String compilation for direct eval | 28 |
| test_loop.js | Sloppy script | None | 27 |
| test_string_exports.js | Module | ./assert.js, ./fixture_string_exports.js | 10 |

The ordered IDs include `tests/` and a final LF per file. Their SHA-256 is
`68d4d7da553167c4711cae13380227e7a00099ecc63135303c471d21cbc1f82c`.

## What earns a pass

Each realm in this profile receives 20,000,000 units of fuel. The full
BigInt test builds, reads and deletes a 1,337-entry Map. A finite budget
above the untrusted default allows those loops to finish without shortening
them. Other resource quotas retain their defaults.

The unmodified source and reachable fixtures must complete in a fresh realm
and drain its jobs. The host then repeats the test in a second fresh realm.
This replay increments a counter on entry to the original assertion helper
and appends one deliberately failing call. The host requires the expected
counter plus one, the intrinsic Error brand and the exact diagnostic for
that final call. A skipped check, silent assertion, wrong error or failed
replay earns no credit. This checks the number of calls, without proving
that every individual assertion ran exactly once.

The counts above come from the unconditional execution paths. BigInt has
60 comparisons, six other arithmetic checks, 11 string conversion checks
(two for each expected exception), three 1,337-iteration Map loops, six
other Map checks and 19 width conversions. Closure has 22 checks plus
two three-iteration loops. Loop has 18 iteration and nine exception checks.
The last assertion in `test_try_catch1` is unreachable on success. The
export test has ten direct calls.

## Exclusions

The remaining 12 stems in the `tests/test_*.js` family are excluded whole.

| Stems | Reason |
| --- | --- |
| array_to_gc, std | QuickJS standard library |
| bjson | QuickJS binary serialization and standard library |
| builtin | QuickJS OS module |
| language | Shell GC call in `test_arguments` |
| worker, worker_module | QuickJS workers, including the helper excluded by `tests.conf` |
| base64, domexception, queue_microtask | Host globals outside ECMAScript |
| dynamic_import_line_numbers, for_of_line_numbers | Engine-specific stack diagnostics |

The other paths in `tests/` are outside this classic family. No separate
Bellard QuickJS copy is counted. The profile makes no claim about the
remaining QuickJS-NG tests or independent authorship of shared tests.

## Run

```sh
bazel test --nocache_test_results //tests/conformance/additional/quickjs_ng:all
bazel test --nocache_test_results //tests/conformance/additional/quickjs_ng:quickjs_ng_strict
```
