const other = create(), source = new BigInt64Array([9n, 4n]);
const proto = Object.getPrototypeOf;
Object.defineProperty(source, "constructor", {
  get() {
    throw 1;
  },
});
let compared = false;
const sorted = other.Uint8Array.prototype.toSorted.call(source, (a, b) => {
  const reversed = source.toReversed();
  if (proto(reversed) !== BigInt64Array.prototype || reversed[0] !== 4n)
    throw 2;
  compared = true;
  return a < b ? -1 : a > b ? 1 : 0;
});
let trace = "";
const changed = Uint8Array.prototype.with.call(
  sorted,
  {
    valueOf() {
      trace += "i";
      return -1;
    },
  },
  {
    valueOf() {
      trace += "v";
      return 7n;
    },
  },
);
compared && trace === "iv" && source[0] === 9n
  && proto(sorted) === other.BigInt64Array.prototype
  && proto(sorted.buffer) === other.ArrayBuffer.prototype
  && proto(changed) === BigInt64Array.prototype
  && proto(changed.buffer) === ArrayBuffer.prototype
  && sorted[0] === 4n && sorted[1] === 9n
  && changed[0] === 4n && changed[1] === 7n;
