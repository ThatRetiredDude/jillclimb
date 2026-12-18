const a = Array(16384).fill(7);
const copy = new Int16Array(a);
let sum = 0;
for (let i = 0; i < 16384; i++) sum += a[i];
a[0] = 42;
sum === 7 * 16384 && a[0] === 42 && copy[0] === 7 && copy[16383] === 7;
