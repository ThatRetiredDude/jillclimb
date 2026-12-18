const p = Iterator.prototype, width = 4294967295;
let reads = 0, closed = 0;
function small() {
  let n = 0;
  return {
    next() {
      reads++;
      n++;
      return { done: n > 2, value: n };
    },
    return() {
      closed++;
      throw 5;
    },
  };
}
const c = p.chunks.call(small(), width);
const w = p.windows.call(small(), width, "allow-partial");
for (const it of [c, w]) {
  const a = it.next();
  if (a.done || a.value.length !== 2 || a.value[0] !== 1 || a.value[1] !== 2)
    throw 1;
  if (!it.return(9).done || !it.next().done) throw 2;
}
const s = p.windows.call(small(), width, "only-full");
if (!s.next().done || !s.return().done) throw 3;
[].values().chunks(1).next().done
  && [].values().windows(2, "allow-partial").next().done
  && reads === 9 && closed === 0;
