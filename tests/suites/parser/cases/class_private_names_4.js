(class {
  #x;
  C = class extends this.#x {
    #x;
    y = this.#x;
  };
});
