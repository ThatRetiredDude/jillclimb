let blocked = false;
try {
  (class {
    static ["prototype"]() {}
  });
} catch (e) {
  blocked = e.name === "TypeError";
}
blocked;
