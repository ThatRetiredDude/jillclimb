# regexpp literal acceptance

This profile covers all 48 JSON files directly under
[`test/fixtures/parser/literal`](https://github.com/eslint-community/regexpp/tree/85e5eb27ed8bc11440a8553a4f51728fd191728f/test/fixtures/parser/literal).
The nested `test262/` directory is excluded in full to avoid repeating
Test262. Bazel fetches only the original fixtures and their
[MIT license](https://github.com/eslint-community/regexpp/blob/85e5eb27ed8bc11440a8553a4f51728fd191728f/LICENSE)
at the revision and SHA-256 pins in [pins.MODULE.bazel](pins.MODULE.bazel).

The [upstream driver](https://github.com/eslint-community/regexpp/blob/85e5eb27ed8bc11440a8553a4f51728fd191728f/test/parser.ts)
expects a literal for 725 `ast` entries and a syntax error for 369 `error`
entries. This profile tests acceptance only. It does not compare regexpp's
ASTs, diagnostics, offsets, separate pattern validator or match behavior.
All 1,094 rows are retained, including repeated spellings across files.
IDs use the sorted file name and the one-based pattern ordinal in source
order. The runner checks a second SHA-256 over headerless UTF-8 TSV rows
with fields `id`, `ecmaVersion`, `strict`, `ast` or `error`, and the key
encoded as lowercase UTF-16BE hex. Each row ends in LF.

Each key occupies the entire expression in `(\n<key>\n);`. The public
parser and compiler must agree. Acceptance requires a RegExp token covering
the exact key. Syntax offsets in the report are byte offsets in this
wrapper. The host checks representative modern grammar before crediting
rejections. No guest code runs.

regexpp's [strict option](https://github.com/eslint-community/regexpp/blob/85e5eb27ed8bc11440a8553a4f51728fd191728f/src/validator.ts)
disables Annex B pattern extensions. Each observation records the fixture's
edition and strict option. jillclimb always uses the current grammar with
Annex B enabled. [conflicts.tsv](conflicts.tsv) lists historical negatives
that current ECMA-262 accepts, with a later positive case and clause numbers
for [literal flags](https://tc39.es/ecma262/multipage/ecmascript-language-expressions.html#sec-regular-expression-literals),
[patterns](https://tc39.es/ecma262/multipage/text-processing.html#sec-patterns)
and [Annex B](https://tc39.es/ecma262/multipage/additional-ecmascript-features-for-web-browsers.html).
The runner reports `CONFLICT` only when both entry points accept the literal
and the complete observation matches the table.

```sh
bazel test --nocache_test_results //tests/conformance/additional/regexpp:regexpp
bazel test --nocache_test_results //tests/conformance/additional/regexpp:regexpp_strict
```

Both targets write `results.tsv` in their test outputs. An unexpected result,
including rejection of a listed literal, fails the run.
