const t = Reflect.construct(Temporal.Duration, [1, 2, 3], target);
reads === 2 && Object.getPrototypeOf(t) === proto
  && Temporal.Duration.from(t).weeks === 3;
