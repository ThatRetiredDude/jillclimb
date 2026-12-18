var a = new Int32Array(new SharedArrayBuffer(4));
var m = Atomics.waitAsync(a, 0, 1), t = Atomics.waitAsync(a, 0, 0, 0);
var caught = false;
try {
  Atomics.wait(a, 0, 0, 0);
} catch (e) {
  caught = e instanceof TypeError;
}
!m.async && m.value === "not-equal" && !t.async && t.value === "timed-out"
  && caught && Atomics.notify(a, 0) === 0 && Atomics.isLockFree(4)
  && Atomics.pause() === undefined;
