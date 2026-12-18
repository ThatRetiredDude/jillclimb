// Existing entries do not bypass callback validation. Bad receivers must not
// invoke a callback or leave a new entry in the original collection.
throws(TypeError, () => Map());
for (const table of [new Map(), new WeakMap()]) {
  const key = {}, other = {};
  const compute = table.getOrInsertComputed;
  check(compute.call(table, key, k => k === key ? 8 : 9) === 8);
  throws(TypeError, () => compute.call(table, key, null));
  throws(TypeError, () => compute.call(table, other, undefined));
  throws(TypeError, () =>
    compute.call({}, key, () => {
      throw 1;
    }));
  check(table.get(key) === 8 && !table.has(other));
}

// Reject the receiver before converting the subject to a string.
const search = RegExp.prototype[Symbol.search];
for (const receiver of [null, undefined, 7, "a", false]) {
  throws(TypeError, () =>
    search.call(receiver, {
      toString() {
        throw 1;
      },
    }));
}
check(search.call(/a/, "data") === 1);
throws(TypeError, () => RegExp.escape(3));
throws(TypeError, () =>
  RegExp.escape({
    toString() {
      throw 1;
    },
  }));
check(new RegExp(RegExp.escape("a+b")).test("a+b"));
throws(SyntaxError, () => new RegExp("x", "gg"));

// Noncapturing and modifier groups never allocate a capture index.
for (const flags of ["u", "v"]) {
  for (const prefix of ["?:", "?s:", "?-i:", "?i-m:"]) {
    const group = "(" + prefix + "x)";
    throws(SyntaxError, () => new RegExp(group + "\\1", flags));
    check(new RegExp(group + "(y)\\1", flags).test("xyy"));
  }
}
for (const literal of ["/]/u", "/a{/u", "/(/"]) {
  throws(SyntaxError, () => eval(literal));
}

throws(TypeError, () => 11n + NaN);
throws(RangeError, () => 2n ** -1n);
check(2n ** 0n === 1n);

// Invalid lengths leave the old length intact, but a failing final length
// update cannot roll back the element writes in splice or unshift.
const list = [9];
for (const size of [undefined, "bad", -1, 0.5, Infinity, 2 ** 32]) {
  throws(RangeError, () => list.length = size);
  check(list.length === 1 && list[0] === 9);
}
list.length = null;
check(list.length === 0);
const max = 2 ** 32 - 1;
list.length = max;
throws(RangeError, () => list.splice(max, 0, "end"));
check(list.length === max && list[max] === "end");
const fixed = Object.defineProperty({ 0: 8 }, "length", { value: 1 });
throws(TypeError, () => Array.prototype.unshift.call(fixed, 7));
check(fixed.length === 1 && fixed[0] === 7 && fixed[1] === 8);
Object.prototype.length = () => 0;
for (const value of [[], "a"]) throws(TypeError, () => value.length());
delete Object.prototype.length;

// Borrowing the array method uses the public length, even on a typed array.
const localize = Array.prototype.toLocaleString;
for (const value of [null, undefined])
  throws(TypeError, () => localize.call(value));
const bad = { toLocaleString: 0 };
for (const value of [[bad], { 0: bad, length: 1 }]) {
  throws(TypeError, () => localize.call(value));
}
const bytes = new Uint8Array([3, 4]);
Object.defineProperty(bytes, "length", { value: 4 });
check(localize.call(bytes) === [3, 4, undefined, undefined].toLocaleString());

// JSON rejects malformed input and cycles, not repeated objects in siblings.
for (const input of ["[\"☀\";2]", "{\"a\":1}x"])
  throws(SyntaxError, () => JSON.parse(input));
for (const depth of [0, 63, 64, 70]) {
  const root = {};
  let tip = root;
  for (let i = 0; i < depth; ++i) tip = tip.next = {};
  for (const ancestor of [root, tip]) {
    tip.next = ancestor;
    throws(TypeError, () => JSON.stringify(root, (k, v) => v, 1));
  }
}
const leaf = {};
check(JSON.stringify([leaf, leaf]) === "[{},{}]");
true;
