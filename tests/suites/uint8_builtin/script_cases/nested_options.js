function nested(n) {
  if (n === 0) return "base64";
  var a = Uint8Array.fromBase64("AA==", {
    get alphabet() {
      return nested(n - 1);
    },
  });
  return a.at(0) === 0 ? "base64" : "invalid";
}
nested(32) === "base64";
