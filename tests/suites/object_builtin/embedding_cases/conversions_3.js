let object = {};
Object.defineProperty(object, Symbol.toStringTag, {
  get() {
    return this === object ? "Test" : "Wrong";
  },
});
object.toLocaleString() === "[object Test]";
