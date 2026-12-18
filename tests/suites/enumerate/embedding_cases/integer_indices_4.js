let a = new Float32Array(2), names = "";
a.last = 3;
for (let k in a) {
  names += k;
  if (k === "0") a.buffer.transfer();
}
names === "0last" && a.length === 0;
