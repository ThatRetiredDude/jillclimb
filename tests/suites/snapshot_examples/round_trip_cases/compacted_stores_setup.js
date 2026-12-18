new ArrayBuffer(65536);
let bytes = new Uint8Array(7);
bytes[6] = 22;
function capture(x) {
  return [arguments, () => x];
}
capture(0);
let pair = capture(bytes);
let m = new Map();
m.set("before", 1);
let cleared = m.values();
cleared.next();
m.clear();
m.set("after", 2);
let deleted = m.values();
deleted.next();
m.delete("after");
for (let i = 0; i < 96; ++i) {
  let key = BigInt(i);
  if (i % 2) m.set(key, i);
}
0;
