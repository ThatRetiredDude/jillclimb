return Object.getPrototypeOf(value) === null
  && Reflect.setPrototypeOf(value, null) === false
  && Reflect.setPrototypeOf(value, {}) === false
  && rejected(() => Object.setPrototypeOf(value, null));
