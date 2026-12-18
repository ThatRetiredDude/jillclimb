var v = new Uint16Array(a, 2, 5), w = new Uint16Array(b, 2, 4);
v.set(new Uint16Array([11, 22, 33, 44, 55]));
v.set(w, 1);
a !== b && v.join() === "11,11,22,33,44";
