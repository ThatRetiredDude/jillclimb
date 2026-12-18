import a from "1";
import b from "2";
globalThis.width = a.length;
let x = b, n = 0;
while (Array.isArray(x)) {
  n++;
  x = x[0];
}
globalThis.depth = x === 7 && n;
