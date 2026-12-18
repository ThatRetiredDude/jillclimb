return !Reflect.isExtensible(value)
  && Reflect.preventExtensions(value) === false
  && rejected(() => Object.preventExtensions(value));
