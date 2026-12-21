// Equal function text does not imply the same defining script.
const submitted = () => "🗻";
({
  alias: submitted,
  inherited: eval("() => \"🗻\""),
  detached: Function("return () => \"🗻\"")(),
  bound: submitted.bind(null),
  proxy: new Proxy(submitted, {
    get() {
      throw "trap";
    },
  }),
  native: Math.max,
});
