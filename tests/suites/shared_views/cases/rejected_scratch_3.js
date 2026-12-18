var src = new Uint8Array(b, 0, 3), dst = new Uint8Array(a, 1, 3);
src.set([1, 2, 3]);
dst[2] = 4;
true;
