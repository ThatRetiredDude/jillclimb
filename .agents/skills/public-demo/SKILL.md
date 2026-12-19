---
name: public-demo
description: Publish or refresh the jillclimb browser demo from origin/main when the user requests deployment.
---

Use a clean checkout of freshly fetched `origin/main`. Preserve local work. Both
commands must pass before publication.

```sh
mise run web-with-conformance
bazel test --config=conformance //bin/web:site_with_conformance_test
```

The test checks the packaged files against the native report. A complete report
can include failed grades.

Use `$sites:sites` to update the
[existing demo](https://jillclimb.openai.chatgpt.site/) without changing its
audience. Before publishing, verify the checkout is still clean, `dist/` matches
`bazel-bin/bin/web/site_with_conformance/` including `NOTICES.txt`, and
`dist/conformance.json` names the checked-out commit.

On the live site, the console loads, Conformance shows the published commit and
Compare shows its first eight characters. The server delivers compressed `.wasm`
as `application/wasm` and `NOTICES.txt` as UTF-8 text. Report the URL and
commit.
