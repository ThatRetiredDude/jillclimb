const load = child().global.eval("name => import(name)");
try {
  load({
    toString() {
      return "dep";
    },
  });
} catch (e) {
  42;
}
