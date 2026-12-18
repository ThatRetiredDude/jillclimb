var a = new Int32Array(new SharedArrayBuffer(4)), answer;
var p = Atomics.waitAsync(a, 0, 0, 2.1).value;
p.then(v => answer = v);
