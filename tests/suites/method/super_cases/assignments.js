let k = Symbol(), n = 0;
let parent = {
  get [k]() {
    return this.v;
  },
  set [k](x) {
    this.v = x;
  },
};
let o = {
  __proto__: parent,
  v: 7n,
  f() {
    let a = super[k]++, b = ++super[k];
    super[k] ||= ++n;
    super[k] ??= ++n;
    super[k] &&= 12;
    let c = this.v;
    ({ x: super[k] = 30 } = {});
    let d = this.v;
    [super[k]] = [40];
    return a === 7n && b === 9n && c === 12 && d === 30 && this.v === 40;
  },
};
o.f() && n === 0;
