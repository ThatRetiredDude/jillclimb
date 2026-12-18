delete object.x;
object[Symbol.unscopables] = { x: true };
g.next(3).value === "key" && object.x === 3;
