var log = "";
Atomics.waitAsync(a, 0, 0).value.then(v => log += v);
