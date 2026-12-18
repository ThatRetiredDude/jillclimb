// Only the last duplicate aliases its argument. The missing formal has no alias.
function capture(value, value, omitted) {
    return { args: arguments, read: () => value, missing: () => omitted };
}
const saved = capture(11, 40);
saved.read() === 40 && saved.missing() === undefined;
