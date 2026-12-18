let b = new ArrayBuffer(1, { maxByteLength: 4 });
let it = new Uint8Array(b).values();
let first = it.next();
b.resize(2);
let second = it.next(), end = it.next();
b.resize(3);
first.value === 0 && second.value === 0 && end.done && it.next().done;
