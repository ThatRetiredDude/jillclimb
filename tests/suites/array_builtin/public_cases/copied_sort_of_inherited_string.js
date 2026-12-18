let parent = new String("aaaaaaaaaa\uD800"), obj = Object.create(parent);
Object.defineProperty(obj, "length", { value: 14 });
Object.defineProperty(parent, 11, {
  get() {
    this[12] = "!";
    return "b";
  },
});
let result = Array.prototype.toSorted.call(obj);
result.length === 14 && result[0] === "!" && result[10] === "a"
  && result[11] === "b" && result[12] === "\uD800"
  && Object.hasOwn(result, 13) && result[13] === undefined
  && Object.hasOwn(obj, 12) && !(12 in parent) && !(13 in obj);
