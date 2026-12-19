if (memory.grow(0) !== 1) throw 1;
old.byteLength + new Uint8Array(memory.buffer)[0];
