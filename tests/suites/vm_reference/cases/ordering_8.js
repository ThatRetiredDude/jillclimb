let obj = Object.create({
  get 23() {
    return this;
  },
});
obj[23] === obj && obj[23n] === obj;
