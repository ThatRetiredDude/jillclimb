if (old[0] !== 42 || new Uint8Array(w.mem.buffer)[65536] !== 43) throw 1;
w.read();
