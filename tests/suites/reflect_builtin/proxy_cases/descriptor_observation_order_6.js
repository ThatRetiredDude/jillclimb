let t = {}, d = Object.create(null), p = new Proxy(t, {});
d.value = 3;
Object.prototype.get = 1;
Reflect.defineProperty(p, "x", d) && t.x === 3;
