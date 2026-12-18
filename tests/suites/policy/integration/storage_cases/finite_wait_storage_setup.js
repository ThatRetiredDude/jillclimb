const a = new Int32Array(new SharedArrayBuffer(4));
let observed = "waiting";
try {
  const wait = Atomics.waitAsync(a, 0, 0, 1);
  wait.value.then(v => {
    observed = v;
  });
} catch (_) {
  observed = "caught";
}
"w".repeat(40000);
