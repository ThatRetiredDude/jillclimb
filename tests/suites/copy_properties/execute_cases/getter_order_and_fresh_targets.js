let trace = 0;
const o = {
  get y() {
    trace = trace * 10 + 2;
    return 3;
  },
  get 0() {
    trace = trace * 10 + 1;
    this.extra = 4;
    return { ...{ z: 9 } }.z;
  },
};
const t = { ...o };
trace === 12 && t[0] === 9 && t.y === 3 && t.extra === undefined;
