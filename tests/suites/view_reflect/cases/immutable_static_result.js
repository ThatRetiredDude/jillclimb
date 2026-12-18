var r = new Uint8Array(new ArrayBuffer(1).transferToImmutable()), calls = "";
function C(n) {
  calls += n;
  return r;
}
try {
  Uint8Array.of.call(C);
} catch (e) {
  if (e instanceof TypeError) calls += "o";
}
try {
  Uint8Array.from.call(C, {
    length: 1,
    get 0() {
      throw 4;
    },
  });
} catch (e) {
  if (e instanceof TypeError) calls += "f";
}
calls === "0o1f" && !Uint8Array.from(r).buffer.immutable;
