let b = new ArrayBuffer(4, { maxByteLength: 8 }),
  a = new Uint8Array(b),
  names = "";
for (let k in a) {
  names += k;
  if (k === "0") b.resize(2);
}
names === "01" && a.length === 2;
