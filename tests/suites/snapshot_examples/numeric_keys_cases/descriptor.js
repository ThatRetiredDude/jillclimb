// A frozen data property accepts exactly the SameValue updates.
((value, next) => {
  const target = Object.freeze({ value });
  return Reflect.defineProperty(target, "value", { value: next })
    && Object.is(target.value, next);
});
