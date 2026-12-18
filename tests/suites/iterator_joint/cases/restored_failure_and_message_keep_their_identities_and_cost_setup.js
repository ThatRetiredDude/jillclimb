const original = TypeError;
TypeError = 0;
let n = 0, old;
try {
  Iterator.zip([], { mode: "Invalid" });
} catch (e) {
  old = e;
}
const ref = old;
const bad = {
  [Symbol.iterator]() {
    n++;
    return Symbol.isConcatSpreadable;
  },
};
const lazy = Iterator.concat(bad);
bad[Symbol.iterator] = function() {
  throw 1;
};
old instanceof original && n === 0;
