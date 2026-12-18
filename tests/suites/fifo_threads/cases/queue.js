var trace = 0;
Promise.resolve().then(() => {
  trace = 1;
  try {
    trace += new ArrayBuffer(8).byteLength;
  } catch (e) {
    trace = 101;
  }
}).then(() => {
  trace++;
}, () => {
  trace = 201;
});
Promise.resolve().then(() => {
  trace *= 2;
});
trace;
