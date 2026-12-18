const a = new Array(400000), p = Object.create(Array.prototype);
let visits = 0;
a[200000] = undefined;
a[290000] = 7;
a[399999] = 7;
a["4294967295"] = 8;
a["0290000"] = 8;
Object.defineProperty(p, "300000", {
  get() {
    if (this !== a) throw 1;
    visits++;
    delete this[290000];
    this[280000] = 7;
    return 4;
  },
});
Object.setPrototypeOf(a, p);
a.lastIndexOf(7, 390000) === 280000
  && visits === 1 && a.indexOf(7, 300001) === 399999
  && a.indexOf(undefined) === 200000
  && a.lastIndexOf(undefined, 199999) === -1
  && a.lastIndexOf(8) === -1 && visits === 2
  && a.includes(undefined) && a.at(0) === undefined;
