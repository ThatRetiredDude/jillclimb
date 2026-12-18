function read(parameterName) {
  arguments[0] = 3;
  let localValue = parameterName;
  let effects = 0;
  const captured = () => localValue;
  const holder = {
    get localValue() {
      ++effects;
      return 41;
    },
    [Symbol.unscopables]: { localValue: true },
  };
  with (holder) { if (localValue !== 3) return false; }
  holder[Symbol.unscopables].localValue = false;
  with (holder) { if (localValue !== 41) return false; }
  {
    let localValue = 11;
    if (captured() + localValue !== 14) return false;
  }
  localValue += (localValue = 29, parameterName);
  try {
    localValue;
    let localValue;
    return false;
  } catch (e) {
    if (!(e instanceof ReferenceError)) return false;
  }
  return effects === 1 && captured() === 6 && localValue === 6;
}
read(1);
