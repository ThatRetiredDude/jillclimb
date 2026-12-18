const alias = C.read(target);
if (alias !== pair.proxy || C.has(alias)) throw 3;
try {
  C.read(alias);
  throw 4;
} catch (e) {
  if (!(e instanceof TypeError)) throw 5;
}
pair.revoke();
C.has(target) && !C.has(alias) && C.read(target) === alias;
