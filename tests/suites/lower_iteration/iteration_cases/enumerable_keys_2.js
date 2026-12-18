let n = 0, o = { __proto__: { a: 7, c: 2 }, b: 3, a: 4 };
for (const k in o) n = n * 10 + o[k];
n;
