pair.revoke();
arrow.revoke();
let reads = 0;
const args = {
  get length() {
    reads++;
    return 0;
  },
};
try {
  Reflect.construct(alias, args);
  throw 4;
} catch (e) {
  if (!(e instanceof TypeError)) throw 5;
}
if (reads !== 1) throw 6;
try {
  Reflect.construct(arrow.proxy, args);
  throw 7;
} catch (e) {
  if (!(e instanceof TypeError)) throw 8;
}
try {
  outer();
  throw 9;
} catch (e) {
  if (!(e instanceof TypeError)) throw 10;
}
reads === 1 && typeof alias === "function" && typeof arrow.proxy === "function"
  && typeof plain.proxy === "object";
