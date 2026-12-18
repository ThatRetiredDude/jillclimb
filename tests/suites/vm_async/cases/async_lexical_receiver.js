var v = 0,
  obj = {
    n: 2,
    async add(x) {
      var f = async y => this.n + (await y) + x;
      return await f(3);
    },
  };
obj.add(37).then(result => v = result);
