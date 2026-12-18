let next = 0, closes = 0, reads = 0, checked = 0;
const source = {
  get next() {
    ++next;
  },
  return() {
    ++closes;
    return false;
  },
};
const bad = new Proxy(
  {},
  {
    get() {
      ++reads;
      throw 1;
    },
  },
);
function rejects(method, first, second, kind, name) {
  try {
    Iterator.prototype[method].call(source, first, second);
  } catch (error) {
    if (!(error instanceof kind) || !error.message.startsWith(name)) throw 2;
    ++checked;
  }
}
for (const key of ["chunks", "windows"]) {
  const name = key === "chunks" ? "chunkSize" : "windowSize";
  for (const width of [bad, 1.25, NaN, Infinity])
    rejects(key, width, bad, TypeError, name);
  for (const width of [-0, -1, 2 ** 32])
    rejects(key, width, bad, RangeError, name);
}
rejects("windows", 1, bad, TypeError, "undersized");
for (const skip of [bad, -0.25, NaN, "1"])
  rejects("includes", 1, skip, TypeError, "skippedElements");
for (const skip of [-1, -Infinity, 2 ** 53])
  rejects("includes", 1, skip, RangeError, "skippedElements");
next === 0 && reads === 0 && closes === 22 && checked === closes
  && [NaN].values().includes(NaN) && [0].values().includes(-0, -0)
  && ![1].values().includes(1, Infinity)
  && ![1].values().includes(1, Number.MAX_SAFE_INTEGER)
  && [1].values().chunks(2 ** 32 - 1).next().value[0] === 1
  && [1].values().windows(2 ** 32 - 1, "allow-partial").next().value[0] === 1;
