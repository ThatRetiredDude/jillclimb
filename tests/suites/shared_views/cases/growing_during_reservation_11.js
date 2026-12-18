var src = new Uint8Array(a, 29), dst = new Uint8Array(b, 28);
dst.set([1, 2, 3, 4]);
src.length === 3 && dst.length === 4;
