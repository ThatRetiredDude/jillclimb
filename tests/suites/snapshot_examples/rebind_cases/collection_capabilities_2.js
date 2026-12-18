ref.deref() === record && it.next().value === record
  && typeof ref.deref() === "undefined" && set.has(record)
  && weak.has(record) && weak.has(key) && m.get(record) === 2
  && registry.unregister(key) && !registry.unregister(key);
