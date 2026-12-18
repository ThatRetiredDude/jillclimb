let bad = Atomics.waitAsync(a, 0, 1);
let zero = Atomics.waitAsync(wide, 0, 0n, -1);
let blocked = false;
try {
  Atomics.wait(a, 0, 1, 0);
} catch (e) {
  blocked = e instanceof TypeError;
}
!bad.async && bad.value === "not-equal" && !zero.async
  && zero.value === "timed-out"
  && blocked && Atomics.notify(wide, 0) === 0 && Atomics.isLockFree(4);
