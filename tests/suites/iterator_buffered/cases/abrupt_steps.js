for (const f of [Iterator.prototype.chunks, Iterator.prototype.windows]) {
  let closes = 0;
  for (let stage = 0; stage < 4; stage++) {
    let n = 0, caught = false;
    const h = f.call({
      next() {
        if (!n++) { return { value: 1 }; }
        if (stage === 0) throw 41;
        if (stage === 1) return null;
        if (stage === 2)
          return {
            get done() {
              throw 41;
            },
          };
        return {
          get value() {
            throw 41;
          },
        };
      },
      return() {
        closes++;
        throw 42;
      },
    }, 2);
    try {
      h.next();
    } catch (e) {
      caught = stage === 1 ? e instanceof TypeError : e === 41;
    }
    if (!caught || !h.next().done || !h.return().done || closes !== 0) throw 1;
  }
  const bad = f.call({ next: 42 }, 2),
    no = f.call({
      return() {
        return 17;
      },
    }, 2);
  let errors = 0;
  try {
    bad.next();
  } catch (e) {
    if (e instanceof TypeError) errors++;
  }
  try {
    no.return();
  } catch (e) {
    if (e instanceof TypeError) errors++;
  }
  if (errors !== 2 || !bad.next().done || !no.return().done) throw 2;
}
true;
