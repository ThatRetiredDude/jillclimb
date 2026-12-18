let proto = {}, sym = Symbol(), fields = {};
fields[sym] = new Proxy({ value: 6 }, {});
let o = Object.create(proto, new Proxy(fields, {}));
Object.getPrototypeOf(o) === proto && o[sym] === 6
  && !o.propertyIsEnumerable(sym);
