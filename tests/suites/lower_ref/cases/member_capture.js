let a = { x: 2 }, b = a, k = "x";
a[k] += (a = {}, k = "y", a[k] = 5);
b.x * 10 + a.y;
