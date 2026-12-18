object.x = 99;
object[Symbol.unscopables] = { x: true };
let result = a.next(5);
result.done && result.value === 11 && x === 11 && object.x === 12;
