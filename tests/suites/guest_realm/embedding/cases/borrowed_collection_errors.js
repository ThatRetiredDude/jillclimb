const other = create();
const local = TypeError.prototype, foreign = other.TypeError.prototype;
TypeError = other.TypeError = null;
const a = new Map(), b = new other.Map();
function fails(action, proto) {
  try {
    action();
  } catch (e) {
    return Object.getPrototypeOf(e) === proto
      && Object.hasOwn(e, "message") && e.message.length > 0;
  }
  return false;
}
const size = Object.getOwnPropertyDescriptor(other.Set.prototype, "size").get;
local !== foreign && fails(() => other.Map(), foreign)
  && fails(() => size.call(a), foreign)
  && fails(() => other.Map.prototype.getOrInsertComputed.call(a, 1, 0), foreign)
  && fails(() => Map.prototype.forEach.call(b, null), local)
  && b.size === 0 && a.size === 0;
