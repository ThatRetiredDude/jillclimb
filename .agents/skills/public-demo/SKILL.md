---
name: public-demo
description: Use when asked to publish or republish the jillclimb browser demo from main.
---

1. Fetch `origin` and use a clean checkout of `origin/main`. Preserve any local work.
2. Run `mise run web` and `bazel test //bin/web:site_test`. Stop if either fails.
3. Follow `$sites:sites` to update https://jillclimb.openai.chatgpt.site/ without changing its audience.
   Copy the contents of `bazel-bin/bin/web/site/`, including `NOTICES.txt`, into the site's writable `dist/`.
   Confirm deployment and report the commit and live URL.
