let letters = "a".repeat(500),
  key = {
    [Symbol.toPrimitive]() {
      return 468;
    },
  };
Object.hasOwn(letters, key)
  && Object.getOwnPropertyDescriptor(letters, key).value === "a"
  && letters.propertyIsEnumerable(key);
