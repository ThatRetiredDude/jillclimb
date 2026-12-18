const saved = store.value;
store.value = alias.next().value;
saved === 3 && store.value === 7 && calls === "sgsg" && iter.next().done;
