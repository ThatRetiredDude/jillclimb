const s = Symbol(), tail = [3];
const n = 12345678901234567890123456789n;
const c = Iterator.concat([1, 2], tail), alias = c;
const h = Iterator.zipKeyed(
  { a: c, [s]: [] },
  { mode: "longest", padding: { [s]: n } },
);
tail[Symbol.iterator] = 0;
const row = h.next().value;
row.a === 1 && row[s] === n;
