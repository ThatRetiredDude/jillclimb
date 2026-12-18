let ok = false, closed = false, n = 0;
const step = Proxy.revocable(() => ({ done: ++n > 1 }), {});
const src = {
  [Symbol.asyncIterator]() {
    return this;
  },
  next: step.proxy,
  return() {
    closed = true;
    return {};
  },
};
Array.fromAsync(src).catch(e => {
  ok = e instanceof TypeError && !closed;
});
step.revoke();
!ok;
