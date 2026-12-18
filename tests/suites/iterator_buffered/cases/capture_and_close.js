const p = Iterator.prototype;
let log = "", h;
function busy() {
  try {
    h.next();
    throw 3;
  } catch (e) {
    if (!(e instanceof TypeError)) throw e;
  }
  try {
    h.return();
    throw 4;
  } catch (e) {
    if (!(e instanceof TypeError)) throw e;
  }
}
for (const f of [p.chunks, p.windows]) {
  for (const early of [true, false]) {
    const s = {
      get next() {
        log += "g";
        return function() {
          busy();
          if (this !== s) throw 5;
          log += "n";
          return { value: 2 };
        };
      },
      get return() {
        if (early) {
          if (!h.next().done || !h.return().done) throw 6;
        } else busy();
        log += "r";
        return function() {
          if (this !== s) throw 7;
          log += "f";
          return {};
        };
      },
    };
    h = f.call(s, 2);
    Object.defineProperty(s, "next", { value: null });
    if (!early && h.next().value[1] !== 2) throw 8;
    const out = h.return(77);
    if (
      !out.done || out.value !== undefined || !h.next().done || !h.return().done
    ) throw 9;
  }
}
log === "grfgnnrfgrfgnnrf";
