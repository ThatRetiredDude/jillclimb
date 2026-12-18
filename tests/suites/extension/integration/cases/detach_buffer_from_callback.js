let b = new ArrayBuffer(8);
let view = new Uint8Array(b);
let get = new DataView(b);
let shared = new SharedArrayBuffer(4);
let errors = 0;
try {
  detach(b, undefined);
} catch (e) {
  if (e instanceof TypeError) errors++;
}
try {
  detach(b, 0);
} catch (e) {
  if (e instanceof TypeError) errors++;
}
try {
  detach(shared);
} catch (e) {
  if (e instanceof TypeError) errors++;
}
try {
  detach(view);
} catch (e) {
  if (e instanceof TypeError) errors++;
}
if (b.byteLength !== 8 || shared.byteLength !== 4) throw 1;
if (detach(b) !== undefined || detach(b) !== undefined) throw 2;
try {
  get.getInt8(0);
} catch (e) {
  if (e instanceof TypeError) errors++;
}
b.detached && b.byteLength === 0 && view.length === 0
  && view.buffer === b && errors === 5;
