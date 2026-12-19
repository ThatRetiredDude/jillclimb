old[0] = 42;
try {
  w.mem.buffer;
  throw 1;
} catch (error) {
  if (error !== null) throw error;
}
new Uint8Array(w.mem.buffer)[65536] = 43;
