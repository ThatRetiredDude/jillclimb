var log = "";
Atomics.waitAsync(a, 0, 0, 1).value.then(v => log += v);
