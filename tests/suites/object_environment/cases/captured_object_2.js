o[Symbol.unscopables] = { x: true };
let y = f();
o[Symbol.unscopables].x = false;
f() === 9 && y === 5 && x === 5 && o.x === 9;
