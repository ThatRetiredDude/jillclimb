const other = create();
const dispose = other.eval("(async function*(){})()[Symbol.asyncDispose]");
let trace = "";
const result = dispose.call({
  get return() {
    trace += "get ";
    return () => ({
      get then() {
        trace += "then ";
        return (resolve, reject) => {
          (success ? resolve : reject)(7);
        };
      },
    });
  },
});
result.then(
  v => {
    trace += v === undefined ? "fulfilled " : "? ";
  },
  e => {
    trace += e === 7 ? "rejected " : "? ";
  },
);
dispose.call({ return: 0 }).catch(e => {
  trace += e instanceof other.TypeError ? "bad return " : "? ";
});
Promise.resolve().then(() => {
  trace += "1 ";
}).then(() => {
  trace += "2 ";
}).then(() => {
  trace += "3 ";
});
result instanceof other.Promise && trace === "get then ";
