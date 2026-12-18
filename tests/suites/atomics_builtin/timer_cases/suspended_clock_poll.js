const view = new Int32Array(new SharedArrayBuffer(4));
let answer;
Atomics.waitAsync(view, 0, 0, 1).value.then(v => {
  answer = v;
});
