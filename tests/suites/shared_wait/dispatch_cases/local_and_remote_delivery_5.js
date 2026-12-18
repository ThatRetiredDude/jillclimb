Promise.resolve().then(() => log += "A");
var n = Atomics.notify(b, 0, 2);
Promise.resolve().then(() => log += "B");
n === 2 && log === "" && Atomics.notify(a, 1) === 0
  && Atomics.notify(c, 0) === 1;
