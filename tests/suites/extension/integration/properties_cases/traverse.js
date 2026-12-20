// The host sees the original cycle. Neither a proxy prototype nor
// an own accessor may run, even for a missing index.
function fail() {
  throw new Error("unexpected guest access");
}
const proto = new Proxy({}, new Proxy({}, { get: fail }));
const root = Object.create(proto);
const items = [];
const left = Symbol("same"), right = Symbol("same");
Object.defineProperty(root, "items", { value: items });
items[left] = root;
items[4294967294] = root;
items[2] = undefined;
items["01"] = false;
Object.defineProperty(items, "effect", { get: fail, set: fail });
items["\ud800"] = 7n;
delete items["01"];
items["01"] = true;
Object.defineProperty(items, right, { value: null });
Object.setPrototypeOf(items, proto);

// Spreading the source must resume its own key snapshot after the call.
const source = {
  get cycle() {
    return inspect.call(
      root,
      root,
      "2",
      "4294967294",
      "length",
      "effect",
      "\ud800",
      "01",
      left,
      right,
    );
  },
  tail: true,
};
const copy = { ...source };
copy.cycle === root && copy.tail;
