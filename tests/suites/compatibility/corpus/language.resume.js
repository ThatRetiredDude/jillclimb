// Prototype references, private brands, closures and template sites must not be rebuilt.
(function() {
  child.add(2);
  if (
    child.n !== 42 || child.target !== Child || !child.owns(child)
    || child.owns(new Parent(0)) || Child.instances !== 1
  ) return "class";
  try {
    child.remove();
    return "super deletion";
  } catch (error) {
    if (!(error instanceof ReferenceError)) return "super error";
  }
  if (left() !== 0 || right() !== 2 || skip !== 9 || "skip" in copy)
    return "bindings";
  dropSkipped();
  if ([...names].join() !== "b:4,tail:5" || copy.b !== 4) return "enumeration";
  scope.n = 42;
  if (fromWith() !== 42 || fromEval() !== 42 || dynamic(update(1)) !== 42)
    return "environments";
  try {
    invalidTarget();
    return "write to call";
  } catch (error) {
    if (!(error instanceof ReferenceError)) return "target error";
  }
  if (!removeBinding() || "n" in scope) return "with deletion";
  if (methods.run1.name !== "run1" || !methods.run1()) return "inferred method";
  if (
    template() !== parts || !Object.isFrozen(parts.raw)
    || parts[0] !== "first\n" || parts.raw[0] !== "first\\n"
  ) return "template cache";
  if (
    !(failure instanceof SuppressedError) || failure.error !== child
    || failure.suppressed !== record || events.join() !== "1,2,closed"
  ) return "cleanup";
  return true;
})();
