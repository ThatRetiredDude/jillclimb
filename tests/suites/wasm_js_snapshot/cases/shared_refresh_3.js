var next = new Uint8Array(w.mem.buffer);
if (next[65536] !== 99 || next[0] !== 42) throw 2;
w.read();
