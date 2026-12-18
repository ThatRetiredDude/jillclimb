const load = child().exec("name => import(name)");
try {
  load({
    toString() {
      return "dep";
    },
  });
} catch (e) {
  42;
}
