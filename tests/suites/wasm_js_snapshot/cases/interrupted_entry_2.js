if (w.a.buffer !== a || new Uint8Array(a)[0] !== 42) throw 2;
if (w.b.buffer.byteLength !== 131072 || b.byteLength !== 0) throw 3;
w.read();
