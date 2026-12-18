const g = child(), W = WebAssembly, proto = Object.getPrototypeOf;
const target = g.Function();
target.prototype = 0;
const proxy = new Proxy(target.bind(null), {
  get() {
    return 0;
  },
});
const tag = proto(Reflect.construct(W.Tag, [{ parameters: [] }], target));
const other = proto(Reflect.construct(W.Tag, [{ parameters: [] }], proxy));
const error = proto(Reflect.construct(W.LinkError, [], proxy));
const runtime = proto(Reflect.construct(W.RuntimeError, [], proxy));
tag === other && tag !== W.Tag.prototype && proto(tag) === g.Object.prototype
  && error !== runtime && proto(error) === g.Error.prototype
  && error.name === "LinkError" && runtime.name === "RuntimeError"
  && !("WebAssembly" in g);
