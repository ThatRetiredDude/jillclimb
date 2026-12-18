let id = s => s;
let read = () => id`\uD800${42}\xZ`;
let a = read();
let raw = a.raw;
