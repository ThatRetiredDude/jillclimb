const a = [];
a[0] = a;
const result = a.flat(4000);
result !== a && result.length === 1 && result[0] === a;
