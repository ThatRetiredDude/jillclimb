(module
  (import "a" "f" (func))
  (data $next "B")
  (elem $following func 0)
  (func (export "drop")
    (data.drop $next)
    (elem.drop $following)))
