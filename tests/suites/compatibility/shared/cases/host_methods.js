const context = {};
const read = new Proxy(factory(context, false), {});
const Ctor = new Proxy(factory(context, true), {});
function Target() {}
delete globalThis.factory;
