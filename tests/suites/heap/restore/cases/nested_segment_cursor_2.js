const match = parts.containing(index);
const tail = cursor.next(), done = alias.next();
done.value = 2;
const again = cursor.next();
cursor === alias && log === "number2"
  && first.index === 99 && match !== first && match.index === 0
  && match.segment === first.segment && match.input === input
  && !tail.done && tail.value.index === 5 && tail.value.segment === "\ud800"
  && done.done && again.done && again !== done && again.value === undefined;
