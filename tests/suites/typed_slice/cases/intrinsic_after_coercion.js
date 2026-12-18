const bytes = new ArrayBuffer(6, { maxByteLength: 8 });
const source = new Uint16Array(bytes);
source[0] = 47;
let log = "";
Object.defineProperty(source, "constructor", {
  get() {
    log += "C";
  },
});
const start = {
  valueOf() {
    log += "A";
    bytes.resize(2);
    return 2;
  },
};
try {
  source.subarray(start);
} catch (e) {
  if (e instanceof RangeError) log += "R";
}
const copy = source.slice();
const end = {
  valueOf() {
    log += "D";
    bytes.transfer();
    return 0;
  },
};
try {
  source.subarray(0, end);
} catch (e) {
  if (e instanceof TypeError) log += "T";
}
log === "ACRCDCT" && copy.length === 1 && copy[0] === 47 && source.length === 0;
