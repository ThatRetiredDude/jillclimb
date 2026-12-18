let check = (() => {
  const name = "\uDC00";
  const local = Symbol(name);
  const global = Symbol.for(name);
  const box = Object(local);
  const record = { [global]: box, [Symbol.toStringTag]: name };
  Promise.resolve(local).then(key => {
    record[key] = Symbol.for(name);
  });
  return changed => {
    const keys = Object.getOwnPropertySymbols(record);
    return Symbol.keyFor(local) === undefined && local.description === name
      && keys[0] === Symbol.for(name) && Symbol.keyFor(global) === name
      && keys[1] === Symbol.toStringTag && record[keys[1]] === name
      && record[global].valueOf() === local && global !== local
      && (changed
        ? keys.length === 3 && keys[2] === local && record[box] === global
        : keys.length === 2 && !(box in record));
  };
})();
check(false);
