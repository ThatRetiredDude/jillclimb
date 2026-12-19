if (!waiter.async) throw 1;
try {
  if (notify() !== 1) throw 2;
} catch (reason) {
  if (reason !== null) throw reason;
}
Atomics.notify(view, 0, 1);
