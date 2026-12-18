let caught = 0, closed = 0, marker = {};
const op = Iterator.prototype.join;
for (let step = 0; step < 6; ++step) {
  const src = {
    get next() {
      if (step === 0) throw marker;
      if (step === 1) return 8;
      return function() {
        if (step === 2) throw marker;
        if (step === 3) return null;
        return {
          get done() {
            if (step === 4) throw marker;
          },
          get value() {
            throw marker;
          },
        };
      };
    },
    get return() {
      closed++;
    },
  };
  try {
    op.call(src);
  } catch (e) {
    if (step === 1 || step === 3) { if (e instanceof TypeError) caught++; }
    else if (e === marker) caught++;
  }
}
caught === 6 && closed === 0;
