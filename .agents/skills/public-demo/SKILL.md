---
name: public-demo
description: Use when asked to publish or republish the jillclimb browser demo from main.
---

1. Fetch `origin` and use a clean checkout of `origin/main`. Preserve any local work.
2. Run `mise run web-with-conformance` and `bazel test //bin/web:site_with_conformance_test`. Stop if either fails.
3. Follow `$sites:sites` to update https://jillclimb.openai.chatgpt.site/ without changing its audience.
   Copy all of `bazel-bin/bin/web/site_with_conformance/`, including `NOTICES.txt`, into the site's writable `dist/`.
   Before publishing, verify the checkout is still clean and `dist/conformance.json` names the checked-out `origin/main` commit.
   Confirm deployment and report the commit and live URL.
