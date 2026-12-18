var b = new ArrayBuffer(1, { maxByteLength: 2 });
var t = new Uint8Array(b);
var trace = 0;
var p = t.setFromBase64("-_8=", {
  get alphabet() {
    trace = trace * 10 + 1;
    b.resize(2);
    return "base64url";
  },
  get lastChunkHandling() {
    trace = trace * 10 + 2;
    return "strict";
  },
});
var bytes = t.toHex();
var caught = false;
try {
  t.toBase64({
    get omitPadding() {
      b.transfer();
      return true;
    },
  });
} catch (e) {
  caught = e instanceof TypeError;
}
trace === 12 && p.written === 2 && bytes === "fbff" && caught;
