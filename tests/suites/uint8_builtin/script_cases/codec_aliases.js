var decode = Uint8Array.fromHex, a = decode("ff0000ff");
var b = a.subarray(1, 3);
var p = b.setFromBase64(" -_8= ", { alphabet: "base64url" });
p.read === 6 && p.written === 2 && a.toHex() === "fffbffff"
  && b.toBase64({ omitPadding: true }) === "+/8";
