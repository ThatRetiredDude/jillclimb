const slice = Array.prototype.slice;
Number.prototype.length = 4294967296;
Object.defineProperty(Number.prototype, 0, {
  get() {
    throw 1;
  },
});
let log = "";
const start = {
  valueOf() {
    log += "s";
    return 0;
  },
};
const end = {
  valueOf() {
    log += "e";
    return 1n;
  },
};
try {
  slice.call(null, start, end);
} catch (e) {
  if (e instanceof TypeError) log += "n";
}
try {
  slice.call(7, start, end);
} catch (e) {
  if (e instanceof TypeError) log += "t";
}
try {
  slice.call(7, start);
} catch (e) {
  if (e instanceof RangeError) log += "r";
}
log === "nsetsr";
