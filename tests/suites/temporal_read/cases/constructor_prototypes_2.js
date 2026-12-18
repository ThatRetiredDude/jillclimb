try {
  Reflect.construct(Temporal.PlainDate, [2023, 2, 29], target);
  false;
} catch (e) {
  reads === 1 && e instanceof RangeError;
}
