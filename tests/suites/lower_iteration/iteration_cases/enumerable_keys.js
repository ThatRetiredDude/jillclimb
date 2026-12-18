let n = 0;
for (let k in { 3: 0, 1: 0, 2: 0 }) n = n * 10 + (+k);
n;
