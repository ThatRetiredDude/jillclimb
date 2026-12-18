import * as ns from "1";
globalThis.read = () => ns.n;
let meta = import.meta, keys = "";
for (let key in { a: 1, b: 2 }) {
  keys += await key;
  ns.bump();
}
try {
  await Promise.reject(meta);
} catch (e) {
  if (e !== import.meta || keys !== "ab") throw 1;
}
if (read() !== 42) throw 2;
