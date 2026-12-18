let async = 0, obj = {}, x;
for ((async) of [1]) {}
for (obj.async of [2]) {}
for (\u0061sync of [3]) {}
for ({ x = 4 } of [{}]) {}
let ok = async === 3 && obj.async === 2 && x === 4;
for (async in { k: 5 }) {}
for (async of => 0; false;) {}
async function listen() {
  for await (async of []) {}
}
function* g() {
  [x = yield ({ x = 9 } = {})] = [];
}
const it = g();
ok && async === "k" && !it.next().done && x === 9 && it.next(42).done
  && x === 42;
