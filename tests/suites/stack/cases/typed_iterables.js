// Collected values are written on the same small stack that resumed iteration.
const bytes = new Uint8Array([1, 258]);
const words = new BigInt64Array(new Set([3n, 4n]));
bytes[0] === 1 && bytes[1] === 2 && words[0] === 3n && words[1] === 4n;
