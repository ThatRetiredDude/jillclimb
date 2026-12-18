let a = child(), b = child(), view = new Int32Array(new SharedArrayBuffer(4));
let first = a.Atomics.waitAsync(view, 0, 0).value;
let second = b.Atomics.waitAsync(view, 0, 0, 1).value;
