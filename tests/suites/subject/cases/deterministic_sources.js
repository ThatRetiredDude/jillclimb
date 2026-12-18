if (Date.now() !== 0 || Date.now() !== 1) throw 0;
const a = Math.random(), b = Math.random();
if (a === b) throw 1;
JSON.stringify([a, b]);
