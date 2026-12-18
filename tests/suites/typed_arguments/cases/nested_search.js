const b = new ArrayBuffer(1, { maxByteLength: 2 });
const a = new Uint8Array(b);
let log = "";
const grow = {
  valueOf() {
    log += "g";
    b.resize(2);
    a[1] = 8;
    return 1;
  },
};
const from = {
  valueOf() {
    log += "f";
    if (a.at(grow) !== undefined) throw 1;
    return 0;
  },
};
const needle = {
  valueOf() {
    throw 2;
  },
};
!a.includes(8, from) && a.at(1) === 8 && log === "fg"
  && !a.includes(needle) && a.indexOf(needle) === -1
  && a.lastIndexOf(needle) === -1;
