let log = "",
  v = {
    valueOf() {
      log += "v";
      return -2n;
    },
  };
function make(n) {
  log += n;
  return new BigUint64Array(n + 1);
}
let r = Uint8Array.of.call(make, v);
function reject(C) {
  try {
    Uint8Array.of.call(C, v);
  } catch (e) {
    if (e instanceof TypeError) log += "t";
  }
}
reject(function() {
  return new Uint8Array(0);
});
reject(function() {
  let a = new Uint8Array(1);
  a.buffer.transfer();
  return a;
});
reject(function() {
  return new Proxy(new Uint8Array(2), {});
});
log === "1vttt" && r.length === 2 && r[0] === 18446744073709551614n
  && r[1] === 0n;
