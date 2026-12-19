// Tag and validate convert the sequences before calling the unbound service.
(() => {
  const proto = Object.getPrototypeOf([][Symbol.iterator]());
  const token = () => 42;
  let observed;
  Object.defineProperty(proto, "return", {
    configurable: true,
    get() {
      observed = this;
    }
  });
  let tagLeaked, moduleLeaked;
  try {
    new savedTag({ parameters: ["invalid", token] });
    throw new Error("invalid tag accepted");
  } catch (error) {
    if (!(error instanceof TypeError)) throw error;
  }
  tagLeaked = observed !== undefined;
  observed = undefined;
  const bad = { toString() { throw token; } };
  try {
    WebAssembly.validate(new Uint8Array(), { builtins: [bad, token] });
    throw new Error("invalid module options accepted");
  } catch (error) {
    if (error !== token) throw error;
  }
  moduleLeaked = observed !== undefined;
  delete proto.return;
  return !tagLeaked && !moduleLeaked;
})();
