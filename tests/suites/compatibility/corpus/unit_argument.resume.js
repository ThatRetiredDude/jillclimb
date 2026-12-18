// The first resume must yield the original lone surrogate exactly once.
const first = saved.next();
!first.done && first.value === "\uD800" && saved.next().done;
