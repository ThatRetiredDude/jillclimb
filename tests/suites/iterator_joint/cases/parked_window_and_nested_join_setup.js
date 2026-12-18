let reads = 0, closed = 0;
function* source() {
  try {
    while (reads < 9) yield reads++;
  } finally {
    closed++;
  }
}
const gen = source(), key = Symbol();
const input = { a: gen.windows(4), [key]: [5, 6, 7, 8].values().chunks(2) };
const zipped = Iterator.zipKeyed(new Proxy(input, {}));
const outer = Iterator.concat(zipped, [{ a: [-1], [key]: [11] }]);
const derived = outer.map(row => ({
  toString() {
    const pairs = Iterator.zip([row.a, row[key]]).toArray();
    return pairs[0].values().join(",");
  },
}));
const first = derived.next().value;
first.toString() === "0,5" && reads === 4 && closed === 0;
