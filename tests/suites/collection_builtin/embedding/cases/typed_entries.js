let short = new Uint8Array([5]), pair = new Uint16Array([400, 500]);
let child = Object.create(pair);
Object.setPrototypeOf(short, { 1: 99 });
Object.defineProperty(child, "0", {
  get() {
    pair[1] = 65535;
    return 9;
  },
});
let floats = new Float64Array([NaN, -0]);
let ints = new BigInt64Array([1n, -2n]);
let m = new Map([short, pair, child, floats, ints]);
let o = Object.fromEntries([ints, short]);
m.has(5) && m.get(5) === undefined && m.get(400) === 500
  && m.get(9) === 65535 && Object.is(m.get(NaN), -0)
  && m.get(1n) === -2n && o[1] === -2n && Object.hasOwn(o, 5);
