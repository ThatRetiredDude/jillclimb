var n = 0;
for (let i = 0; i < 10; ++i) ++n;
n += pause(32);
var b = new Uint8Array(4194304);
b[0] = n;
b[0];
