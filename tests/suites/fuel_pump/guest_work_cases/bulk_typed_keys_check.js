const keys = Reflect.ownKeys(view);
keys.length === 2 * n + 1 && keys[0] === "0" && keys[n] === "k1"
  && keys[2 * n - 1] === "k0" && keys[2 * n] === last;
