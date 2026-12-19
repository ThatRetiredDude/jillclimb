const result = Array.prototype.flat.call(new Proxy([4, 2], {}));
result.length === 2 && result[0] === 4 && result[1] === 2;
