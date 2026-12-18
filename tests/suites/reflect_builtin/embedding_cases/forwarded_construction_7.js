let instance = Reflect.construct(C, list, D);
order === 123 && instance.n === 42 && instance.target === D
  && Reflect.getPrototypeOf(instance) === D.prototype;
