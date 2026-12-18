answer === "timed-out" && Atomics.notify(a, 0) === 0;
