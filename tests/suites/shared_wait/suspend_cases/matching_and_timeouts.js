Atomics.wait(a, 0, 1, 2) === "not-equal"
  && Atomics.wait(b, 0, 0n, 0) === "timed-out"
  && Atomics.wait(a, 1, 0, -Infinity) === "timed-out";
