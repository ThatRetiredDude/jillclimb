// A trap cannot add call or construct capabilities to its target.
throws(TypeError, () => Proxy({}, {}));
for (const make of [(...args) => new Proxy(...args), Proxy.revocable]) {
  for (const args of [[], [{}], [null, {}], [{}, 3]]) {
    throws(TypeError, () => make(...args));
  }
}
const plain = new Proxy({}, { apply: () => 1 });
const arrow = new Proxy(() => 2, { construct: () => ({}) });
throws(TypeError, () => plain());
throws(TypeError, () => new arrow());
check(arrow() === 2);
const { proxy, revoke } = Proxy.revocable({ id: 5 }, {});
check(proxy.id === 5);
revoke();
revoke();
throws(TypeError, () => proxy.id);

// A fixed data property uses SameValue. A fixed accessor without a
// getter or setter can neither produce a value nor accept a write.
const fixed = Object.defineProperties(
  {},
  { count: { value: 0 }, empty: { get: undefined, set: undefined } },
);
const view = new Proxy(fixed, { get: () => -0, set: () => true });
throws(TypeError, () => view.count);
throws(TypeError, () => view.empty);
throws(TypeError, () => Reflect.set(view, "count", -0));
throws(TypeError, () => Reflect.set(view, "empty", undefined));
check(Reflect.set(view, "count", 0));
check(new Proxy(fixed, { get: () => undefined }).empty === undefined);
throws(
  TypeError,
  () =>
    Reflect.deleteProperty(
      new Proxy(fixed, { deleteProperty: () => true }),
      "count",
    ),
);

// A configurable property can only be hidden while the target is extensible.
const open = { count: 1 };
const closed = Object.preventExtensions({ count: 1 });
for (const target of [fixed, closed]) {
  const hidden = new Proxy(target, {
    has: () => false,
    getOwnPropertyDescriptor: () => undefined,
    ownKeys: () => [],
  });
  throws(TypeError, () => "count" in hidden);
  throws(TypeError, () => Object.getOwnPropertyDescriptor(hidden, "count"));
  throws(TypeError, () => Reflect.ownKeys(hidden));
}
const hidden = new Proxy(open, { has: () => false, ownKeys: () => [] });
check(!("count" in hidden) && Reflect.ownKeys(hidden).length === 0);
throws(
  TypeError,
  () =>
    Reflect.ownKeys(new Proxy(closed, { ownKeys: () => ["count", "extra"] })),
);

// Neither descriptor trap can invent a permanent property.
for (const key of ["count", "missing"]) {
  const permanent = { configurable: false };
  const fake = new Proxy(open, {
    getOwnPropertyDescriptor: () => permanent,
    defineProperty: () => true,
  });
  throws(TypeError, () => Object.getOwnPropertyDescriptor(fake, key));
  throws(TypeError, () => Reflect.defineProperty(fake, key, permanent));
}
// A non-object descriptor is invalid even when the property could be omitted.
const malformed = new Proxy(open, { getOwnPropertyDescriptor: () => null });
throws(TypeError, () => Reflect.getOwnPropertyDescriptor(malformed, "missing"));
for (const result of [
  { value: 1 },
  { configurable: true },
  { writable: true },
  { enumerable: true },
]) {
  const bogus = new Proxy(fixed, { getOwnPropertyDescriptor: () => result });
  throws(TypeError, () => Reflect.getOwnPropertyDescriptor(bogus, "count"));
}
const data = new Proxy(fixed, {
  getOwnPropertyDescriptor: () => ({ value: 1 }),
});
throws(TypeError, () => Reflect.getOwnPropertyDescriptor(data, "empty"));
const grow = new Proxy(closed, { defineProperty: () => true });
throws(
  TypeError,
  () => Reflect.defineProperty(grow, "more", { configurable: true }),
);

// Non-extensible targets also constrain prototype and extensibility reports.
throws(
  TypeError,
  () => Object.getPrototypeOf(new Proxy(open, { getPrototypeOf: () => 42 })),
);
const reportNull = { getPrototypeOf: () => null };
check(Object.getPrototypeOf(new Proxy(open, reportNull)) === null);
throws(TypeError, () => Object.getPrototypeOf(new Proxy(closed, reportNull)));
const change = new Proxy(closed, { setPrototypeOf: () => true });
throws(TypeError, () => Reflect.setPrototypeOf(change, null));
check(Reflect.setPrototypeOf(change, Object.prototype));
throws(
  TypeError,
  () => Object.isExtensible(new Proxy(closed, { isExtensible: () => true })),
);
throws(
  TypeError,
  () =>
    Object.preventExtensions(
      new Proxy(open, { preventExtensions: () => true }),
    ),
);

// Object turns a false trap result into a throw; Reflect returns the result.
const refuse = new Proxy(open, {
  defineProperty: () => false,
  setPrototypeOf: () => false,
  preventExtensions: () => false,
});
for (const [operation, ...args] of [
  ["defineProperty", "other", {}],
  ["setPrototypeOf", null],
  ["preventExtensions"],
]) {
  check(Reflect[operation](refuse, ...args) === false);
  throws(TypeError, () => Object[operation](refuse, ...args));
}
check(Object.isExtensible(open) && !Object.hasOwn(open, "other"));
true;
