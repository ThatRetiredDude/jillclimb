String.prototype[Symbol.isConcatSpreadable] = true;
const s = "\u{10001}";
const c = Array.prototype.concat;
const result = c.call(s, s);
let rejected = false;
const next = {
  get [Symbol.isConcatSpreadable]() {
    throw 1;
  },
};
try {
  c.call(null, next);
} catch (e) {
  rejected = e instanceof TypeError;
}
rejected && result.length === 3
  && result[0] === "\ud800" && result[1] === "\udc01" && result[2] === s;
