if (result !== pair.proxy || !Stamp.has(result)) throw 5;
pair.revoke();
try {
  new Stamp(result);
  throw 6;
} catch (e) {
  if (!(e instanceof TypeError)) throw 7;
}
Stamp.write(result, peek);
count === 2 && nt() === Stamp && peek() === alt.proxy;
