let o = { x: 1, [Symbol.unscopables]: { x: true } };
with (o) typeof x === "undefined" && delete x && o.x === 1;
