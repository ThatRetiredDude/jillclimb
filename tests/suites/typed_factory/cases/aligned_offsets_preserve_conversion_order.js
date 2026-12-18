const b = new ArrayBuffer(0), d = new DataView(b), marker = {};
const arg = {
  valueOf() {
    throw marker;
  },
};
function observe(f) {
  try {
    f();
  } catch (e) {
    if (e === marker) return "m";
    if (e instanceof RangeError) return "r";
    throw e;
  }
  return "-";
}
function at(i) {
  return observe(() => new Uint8Array(b, i, arg))
    + observe(() => new Uint16Array(b, i, arg))
    + observe(() => new DataView(b, i, arg))
    + observe(() => d.setUint8(i, arg));
}
at(-0.75) === "mmmm" && at(1) === "mrrm" && at(2) === "mmrm"
  && at(2 ** 53 - 1) === "mrrm" && at(2 ** 53) === "rrrr";
