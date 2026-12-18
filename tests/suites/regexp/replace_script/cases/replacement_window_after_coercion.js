const replace = RegExp.prototype[Symbol.replace];
const raw = new Proxy(
  {},
  {
    get() {
      throw 1;
    },
  },
);
const a = { 0: "a", index: 0, length: 1, groups: null };
const b = { 0: "b", index: 1, length: 1, groups: raw };
const list = [a, b, null];
let calls = 0;
const rx = {
  flags: "g",
  exec() {
    return list[calls++];
  },
};
const out = replace.call(rx, "ab", function(...args) {
  if (calls !== 3) throw 2;
  if (args[0] === "a") {
    if (args.length !== 4 || args[3] !== null) throw 3;
    return {
      toString() {
        b.length = 10;
        b[9] = 42;
        return "A";
      },
    };
  }
  if (
    args.length !== 13 || args[8] !== undefined || args[9] !== "42"
    || args[10] !== 1 || args[11] !== "ab" || args[12] !== raw
  ) throw 4;
  return "B";
});
out === "AB";
