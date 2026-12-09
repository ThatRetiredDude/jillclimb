# FormatJS NumberFormat

This profile covers the complete [style and notation composition family](https://github.com/formatjs/formatjs/blob/62b73b7b1d9d43d3c90ab82f77ffa228b23616ea/packages/intl-numberformat/tests/notation-composition.test.ts). It checks Jillclimb’s native `Intl.NumberFormat` through the shared subject with the conformance policy and no grants. Locale data can differ from the polyfill’s data. Differences count as failures against the pinned expectations.

```sh
bazel test --nocache_test_results //tests/conformance/additional/formatjs:formatjs
bazel test --nocache_test_results //tests/conformance/additional/formatjs:formatjs_strict
```

## Scored cases

One result in `results.tsv` corresponds to one expanded Vitest title. All 163 comparisons contribute to 19 parent verdicts. Each title line below refers to the pinned TypeScript file. The case ID prefix is `notation-composition/`.

| Line | ID suffix | Cases | Comparisons per case |
| ---: | --- | ---: | ---: |
| 13 | `percent-{en,de,tr}` | 3 | 3 |
| 26 | `affix-{zero,neg-zero,half,negative,nan,infinity,neg-infinity}` | 7 | 20 |
| 57 | `accounting-long` | 1 | 1 |
| 72 | `round-{9.994,9.995,9999.5}` | 3 | 1 |
| 84 | `group-{undefined,false,always}` | 3 | 1 |
| 90 | `percent-ranges` | 1 | 3 |
| 105 | `signed-endpoints` | 1 | 4 |

The host reads the expected strings from the fixture, including nonbreaking spaces. It creates the formatters in source order and reuses each for the assertions that share it. Each independent formatter group gets a fresh realm. Percent rounding takes **strings**. An explicitly undefined grouping option stays present. The host checks the exact own enumerable keys of each selected part and compares fields in order, including range sources. The report retains each observation or the setup failure that prevented it.

Each affix comparison constructs both standard and compact formatters. Each result needs a nonempty integer, NaN or infinity part according to the input, exactly one nonempty percent part and appropriate sign parts under [GetNumberFormatPattern](https://tc39.es/ecma402/#sec-getnumberformatpattern). Both formatters must report the requested locale, percent style, notation and sign option. If either resolves `ar-SS` to `ar`, the profile records even a matching pair as unsupported because the regional defaults can differ.

## Compact rounding conflicts

With the English K and M patterns, two upstream expectations keep a redundant fractional digit. The compact [digit defaults](https://tc39.es/ecma402/#sec-setnumberformatdigitoptions) permit one significant digit. After percent scaling and the [carry to the next exponent](https://tc39.es/ecma402/#sec-computeexponent), [ToRawPrecision](https://tc39.es/ecma402/#sec-torawprecision) removes the optional zero. Jillclimb and the pinned Node and Bun produce the same shorter strings. Both IDs remain failures in the full denominator.

| Case | Pinned expectation | Observed |
| --- | --- | --- |
| `notation-composition/round-9.995` | `1.0K%` | `1K%` |
| `notation-composition/round-9999.5` | `1.0M%` | `1M%` |

## Unscored zh-TW comparisons

`overlap.tsv` records every cell of the [decimal](https://github.com/formatjs/formatjs/blob/62b73b7b1d9d43d3c90ab82f77ffa228b23616ea/packages/intl-numberformat/tests/signDisplay-zh-TW.test.ts) and [USD accounting](https://github.com/formatjs/formatjs/blob/62b73b7b1d9d43d3c90ab82f77ffa228b23616ea/packages/intl-numberformat/tests/signDisplay-currency-zh-TW.test.ts) tables. The drivers assert 52 cells. The last two decimal columns are eight further table entries for positive infinity and NaN. All 60 already appear in Test262 under `intl402/NumberFormat/prototype/format/` with the same basenames and the `.js` extension. The auxiliary report distinguishes called from uncalled cells and contributes nothing to the score.

## Provenance and exclusions

[Bazel pins](pins.MODULE.bazel) fetch the three fixtures and the [package MIT license](https://github.com/formatjs/formatjs/blob/62b73b7b1d9d43d3c90ab82f77ffa228b23616ea/packages/intl-numberformat/LICENSE.md) at FormatJS revision `62b73b7b1d9d43d3c90ab82f77ffa228b23616ea` by SHA-256. Copyright © 2023 FormatJS. Imports, registration hooks, TypeScript, Vitest and polyfills are never executed.

The [test directory](https://api.github.com/repos/formatjs/formatjs/git/trees/5e934230468a6d4a395ce28a60bfe47aaa2937cb?recursive=1) has 109 files. The other 106 fall outside this profile.

- The 92 generated comparison files form a separate snapshot corpus. Each of `currency`, `decimal`, `percent` and `unit` has the matching `<name>Test.ts` driver and `__snapshots__/<locale>.generated.test.ts.snap` for da, de, en, en-BS, en-GB, es, fr, id, it, ja, ko, ms, nb, nl, pl, pt, ru, sv, th, tr, uk and zh.
- Five `internal/*.test.ts` files exercise polyfill internals or selection. Their basenames are `compact-preprocessing`, `decimal-cache`, `exponent-rounding`, `number-patterns` and `should-polyfill`.
- The nine remaining root `*.test.ts` files cover different families. Their basenames are `currency-code`, `fast-path-optimizations`, `format_to_parts`, `legacy`, `misc`, `notation-compact-ko-KR`, `notation-compact-zh-TW`, `unit-zh-TW` and `value-tonumber`. Some contain Test262 examples.
