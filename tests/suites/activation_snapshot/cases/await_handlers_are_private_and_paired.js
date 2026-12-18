let gate = Promise.withResolvers(), log = "";
let wait = async x => {
  await gate.promise;
  log += x;
};
wait("a");
wait("b");
let f = () => {
  log += "c";
};
let bound = f.bind(null), proxy = new Proxy(f, {});
let weak = new WeakRef(f), registry = new FinalizationRegistry(f);
gate.promise.then(f);
f;
