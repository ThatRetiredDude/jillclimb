var target = new Uint8Array(1), err = false;
function C() {
  return target;
}
try {
  Array.of.call(C, 298);
} catch (e) {
  err = e instanceof TypeError;
}
err && target[0] === 42;
