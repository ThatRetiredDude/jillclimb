// A single UTF-16 unit has an immediate ID, not a slot before the generator.
function* echo(unit) { yield unit; }
const saved = echo("\uD800");
true
