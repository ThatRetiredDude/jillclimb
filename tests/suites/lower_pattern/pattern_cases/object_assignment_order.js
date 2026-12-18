let o = { x: 1 }, dst = {};
({ x: dst[o.x = 7] } = o);
dst[7];
