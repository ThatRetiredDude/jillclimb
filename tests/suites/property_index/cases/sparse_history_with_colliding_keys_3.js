const keys = Reflect.ownKeys(o);
keys.length === 9 && keys[0] === "b" && keys[6] === k
  && keys[7] === "a" && keys[8] === s
  && o.b === 12 && o.c === 13 && o.d === 14 && o.a === 18
  && o[k][s] === nested.x && !("z" in o);
