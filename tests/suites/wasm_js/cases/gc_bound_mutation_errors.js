return rejected(Reflect.deleteProperty.bind(null, value, 0))
  && rejected(Reflect.set.bind(null, value, 0, 1));
