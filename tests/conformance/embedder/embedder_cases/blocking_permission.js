if (
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 2)
  !== "timed-out"
) throw 1;
