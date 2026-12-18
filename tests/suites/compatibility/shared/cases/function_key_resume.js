const buffer = new ArrayBuffer(4);
saved(buffer);
new Uint8Array(buffer)[0] === 42;
