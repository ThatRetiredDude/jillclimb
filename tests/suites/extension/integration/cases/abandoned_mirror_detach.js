let b = new ArrayBuffer(1);
retire(b);
let protectedKey = false;
try {
  b.transfer();
} catch (e) {
  protectedKey = e instanceof TypeError;
}
protectedKey && !b.detached && new Uint8Array(b)[0] === 7;
