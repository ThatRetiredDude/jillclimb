let key = {}, sym = Symbol(), log = "";
let m = new Map(),
  s = new Set([key, sym]),
  cursor = m.entries(),
  tail = s.values();
function* walk() {
  try {
    yield* cursor;
    yield* tail;
  } finally {
    log += "f";
  }
}
let it = walk(), links = new WeakMap([[it, cursor]]);
m.set(key, it);
m.set(1, null);
let first = it.next().value;
first[0] === key && first[1] === it && log === "";
