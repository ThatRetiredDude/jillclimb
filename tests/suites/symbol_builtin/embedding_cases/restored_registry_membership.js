const absent = Symbol(), empty = Symbol(""), blank = Symbol.for("");
const known = Symbol.iterator, local = Symbol(known.description);
const registered = Symbol.for(known.description);
const weak = new WeakMap([[known, absent], [local, empty]]);
