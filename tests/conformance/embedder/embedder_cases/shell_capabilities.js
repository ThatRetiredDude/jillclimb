const a = new SharedArrayBuffer(1), b = new SharedArrayBuffer(1);
const x = new Uint8Array(a), y = new Uint8Array(b);
x[0] = 7;
$share(a);
$share(a, b);
if (y[0] !== 7) throw 1;
y[0]++;
if (x[0] !== 8 || typeof $guestTimeout !== "undefined") throw 2;
