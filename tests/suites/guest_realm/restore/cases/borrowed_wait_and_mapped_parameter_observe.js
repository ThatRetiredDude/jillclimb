result[0] === "ok" && result[1] === 7
  && item.args[0] === 9 && item.read() === 7
  && Object.getPrototypeOf(result) === g.Array.prototype
  && Object.getPrototypeOf(item.task) === g.Promise.prototype;
