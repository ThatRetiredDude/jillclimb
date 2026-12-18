// The buffer remains readable but the guest still cannot transfer it.
let blocked = false;
try {
  transferLocked();
} catch (e) {
  blocked = e instanceof TypeError;
}
blocked && !locked.detached && view.buffer === locked && view[0] === 42
  && !woken && Atomics.notify(waiting, 0) === 1;
