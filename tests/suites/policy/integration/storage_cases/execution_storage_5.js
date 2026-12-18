let m = new Map();
for (let j = 0; j < 10; j++) { m.set(j, 2 * j); }
m.get(9) === 18 && m.size === 10;
