read() === a && read().raw === raw && a[0] === "\uD800" && a[1] === undefined
  && raw[1] === "\\xZ" && Object.isFrozen(raw) && (id`\uD800${42}\xZ` !== a);
