// The split limit is converted exactly once before a zero limit skips scanning.
let calls = 0;
const parts = "abc".split(/b/, {
  valueOf() {
    calls++;
    return 0;
  },
});
parts.length === 0 && calls === 1;
