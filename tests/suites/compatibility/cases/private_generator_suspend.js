const privateValue = 123;
const it = events(privateValue);
it.next().value === "paused";
