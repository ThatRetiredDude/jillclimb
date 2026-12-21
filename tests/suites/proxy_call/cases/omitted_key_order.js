// Reordering a closed target's keys must not change the outer diagnostic.
const record = Object.preventExtensions({ a: 1, b: 2 });
function failure(keys) {
  const target = new Proxy(record, { ownKeys: () => keys });
  if (Reflect.ownKeys(target)[0] !== keys[0]) throw 1;
  try {
    Reflect.ownKeys(new Proxy(target, { ownKeys: () => [] }));
    throw 2;
  } catch (error) {
    if (!(error instanceof TypeError)) throw error;
    return error.message;
  }
}
failure(["a", "b"]) === failure(["b", "a"]);
