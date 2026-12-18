(() => {
  const promise = {};
  let trace = "";
  const source = {
    get [Symbol.iterator]() {
      trace += "iterator ";
    },
  };
  const ctor = Proxy.revocable(function(executor) {
    trace += "construct ";
    executor(() => {
      trace += "resolve ";
    }, error => {
      trace += error instanceof TypeError ? "reject" : "wrong";
    });
    ctor.revoke();
    return promise;
  }, {});
  ctor.proxy.resolve = value => value;
  return Promise.all.call(ctor.proxy, source) === promise
    && trace === "construct reject";
})();
