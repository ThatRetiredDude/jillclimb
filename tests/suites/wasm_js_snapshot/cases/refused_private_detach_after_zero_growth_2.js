if (new Uint8Array(w.mem.buffer)[0] !== 42 || old.byteLength !== 0) throw 3;
w.read();
