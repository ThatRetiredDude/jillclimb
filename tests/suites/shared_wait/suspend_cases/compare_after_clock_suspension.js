var r = Atomics.waitAsync(b, 0, 0n, 2);
r.async === false && r.value === "not-equal";
