let o = { x: 7, [Symbol.unscopables]: true };
with (o) x === 7;
