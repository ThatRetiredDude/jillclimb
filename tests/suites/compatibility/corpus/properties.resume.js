// The legacy match record survives until another successful match replaces it.
(function() {
  if (
    RegExp.input !== "<abc-123>" || RegExp.$1 !== "abc" || RegExp.$2 !== "123"
    || RegExp.leftContext !== "<" || RegExp.rightContext !== ">"
  ) return "last match";
  RegExp.input = {
    toString() {
      return "next";
    },
  };
  if (RegExp.input !== "next" || RegExp.lastMatch !== "abc-123")
    return "match input";

  const desc = Object.getOwnPropertyDescriptor(parent, key);
  if (
    desc.get !== get || desc.set !== set || Object.hasOwn(item, key)
    || !parent.propertyIsEnumerable(key) || lookups !== 5
  ) return "descriptor";
  if (
    !Reflect.set(wrapper, key, 42) || failure.cause !== item
    || get.call(item) !== 42
    || Object.prototype.toString.call(wrapper) !== "[object Record]"
  ) return "receiver";
  failure.stack = wrapper.kind;
  if (!Object.hasOwn(failure, "stack") || failure.stack !== "Record")
    return "stack";
  item.__defineGetter__("alias", get);
  item.__defineSetter__("alias", set);
  item.alias++;
  if (item.n !== 43 || item.__lookupSetter__("alias") !== set)
    return "legacy accessors";

  if (
    Reflect.has(last, "0") || Object.hasOwn(floats, "2")
    || Reflect.defineProperty(last, "0", descriptor)
  ) return "shrunken view";
  block.resize(16);
  if (
    last.length !== 2 || last[0] !== 0
    || !Reflect.defineProperty(floats, 2, descriptor)
    || !Reflect.set(last, "1", 2) || Reflect.deleteProperty(floats, "1")
    || Reflect.ownKeys(floats).join() !== "0,1,2,3"
  ) return "regrown view";
  const copy = new Float64Array(floats);
  floats.copyWithin(0, 2).fill(7, -2);
  if (
    !copy.includes(NaN) || copy.indexOf(NaN) !== -1 || copy.lastIndexOf(2) !== 3
    || copy.indexOf(2, -2) !== 2 || copy.with(-1, 42).at(-1) !== 42
    || !Object.is(copy[1], -0) || last.join() !== "7,7"
  ) return "overlapping writes";
  if (
    Reflect.set(view, 0, 1) || Reflect.defineProperty(view, "0", { value: 1 })
    || view[0] !== 9 || Object.getOwnPropertyDescriptor(view, "0").writable
  )
    return "immutable properties";
  return true;
})();
