let read = false;
const item = {
  [Symbol.asyncDispose]: 1,
  get [Symbol.dispose]() {
    read = true;
  },
};
try {
  await using a = item, b = null;
} catch (e) {
  globalThis.result = !read && e.name === "TypeError";
}
