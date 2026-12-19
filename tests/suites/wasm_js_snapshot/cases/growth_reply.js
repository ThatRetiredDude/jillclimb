var next = new Uint8Array(mem.buffer);
next[0] === 42 && next.length === 2 * 65536;
