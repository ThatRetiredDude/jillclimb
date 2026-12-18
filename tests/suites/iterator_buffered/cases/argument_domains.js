const p = Iterator.prototype;
let closes = 0, next = 0, coerced = 0;
const src = {
  get next() {
    next++;
    throw 4;
  },
  get return() {
    closes++;
    throw 5;
  },
};
const arg = {
  valueOf() {
    coerced++;
    return 1;
  },
  toString() {
    coerced++;
    return "only-full";
  },
};
function reject(f, n, mode, kind) {
  let before = closes, caught = false;
  try {
    f.call(src, n, mode);
  } catch (e) {
    caught = e instanceof kind;
  }
  if (!caught || closes !== before + 1) throw 6;
}
const types = [
  undefined,
  null,
  false,
  "1",
  arg,
  1n,
  Symbol(),
  new Number(1),
  0.4,
  -0.4,
  NaN,
  Infinity,
  -Infinity,
];
const ranges = [0, -0, -1, 4294967296, 1e50];
const opts = [
  "allow",
  "ONLY-FULL",
  null,
  true,
  1,
  arg,
  new String("only-full"),
];
for (const f of [p.chunks, p.windows]) {
  for (const x of types) reject(f, x, arg, TypeError);
  for (const x of ranges) reject(f, x, arg, RangeError);
  let caught = false;
  try {
    f.call(0, 0);
  } catch (e) {
    caught = e instanceof TypeError;
  }
  if (!caught) throw 7;
}
for (const x of opts) reject(p.windows, 1, x, TypeError);
const a = [1].values().windows(1, "only-full"), b = [2].values().chunks(1, arg);
next === 0 && coerced === 0 && a.next().value[0] === 1
  && b.next().value[0] === 2;
