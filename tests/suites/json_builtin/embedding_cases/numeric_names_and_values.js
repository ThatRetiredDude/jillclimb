const box = new String("key");
box.toString = () => 0n;
const obj = { 0: -0, NaN: NaN, Infinity: Infinity };
const text = JSON.stringify(obj, [NaN, Infinity, box, -0]);
if (text !== "{\"NaN\":null,\"Infinity\":null,\"0\":0}") throw 1;
if (JSON.stringify(obj, []) !== "{}") throw 2;
box.toString = () => Symbol();
try {
  JSON.stringify(obj, [box]);
  throw 3;
} catch (e) {
  if (!(e instanceof TypeError)) throw 4;
}
obj[0n] === 0 && NaN in obj && Infinity in obj;
