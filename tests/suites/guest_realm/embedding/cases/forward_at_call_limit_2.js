const p = Promise.resolve(7);
p.constructor = undefined;
p.then();
