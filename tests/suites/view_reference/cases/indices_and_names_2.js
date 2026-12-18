var a = new Float32Array(4);
a[1] = 7.5;
a[1] += 1;
a[1] === 8.5 && a[1.25] === undefined;
