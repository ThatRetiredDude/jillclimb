var a = new Uint8Array(3), b = new Uint8Array(1);
var p = a.setFromBase64("AQID?"), q = a.setFromBase64("AQID ");
var r = b.setFromBase64("AQI?");
p.read === 4 && p.written === 3 && q.read === 4 && q.written === 3
  && r.read === 0 && r.written === 0 && a.toHex() === "010203" && b[0] === 0;
