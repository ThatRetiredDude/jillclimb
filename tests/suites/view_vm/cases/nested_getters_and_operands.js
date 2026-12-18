var bytes = Uint8Array.fromHex("0102");
var order = "";
var operand = {
  valueOf: function() {
    order += "v";
    return 3;
  },
};
var opts = {
  get alphabet() {
    order += "a";
    Atomics.add(bytes, 0, operand);
    return "base64";
  },
  get omitPadding() {
    order += "o";
    return true;
  },
};
bytes.toBase64(opts) === "BAI" && order === "avo" && bytes[0] === 4;
