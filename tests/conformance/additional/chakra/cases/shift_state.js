Array.isArray(arr) && arr.length === 10 && !Object.hasOwn(arr, 0)
  && arr[0] === "hello world" && arr[1] === 123 && arr[9] === "p9"
  && Object.getOwnPropertyDescriptor(Object.prototype, "0").set === undefined;
