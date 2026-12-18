var tail = new Uint8Array(w, 28);
w.grow(37);
tail[1] = 39;
tail[4] = 42;
tail[5] = 43;
tail.toHex() === "012703042a2b000000";
