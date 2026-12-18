let b = new ArrayBuffer(2), a = new Uint8Array(b), order = "";
let src = {
  get length() {
    order += "l";
    return {
      valueOf() {
        order += "v";
        throw 13;
      },
    };
  },
};
let off = {
  valueOf() {
    order += "o";
    return -1;
  },
};
try {
  a.set.call({}, src, off);
} catch (e) {
  if (e instanceof TypeError) order += "t";
}
try {
  a.set(src, Infinity);
} catch (e) {
  if (e === 13) order += "e";
}
b.transfer();
try {
  a.set(src, off);
} catch (e) {
  if (e instanceof RangeError) order += "r";
}
try {
  a.set(src);
} catch (e) {
  if (e instanceof TypeError) order += "d";
}
order === "tlveord";
