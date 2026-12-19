(module
  (type $box (struct (field i32)))
  (global $last (export "last") (mut (ref null $box))
    ref.null $box)
  (func (export "new") (param i32) (result (ref $box))
    local.get 0
    struct.new $box
    global.set $last
    global.get $last
    ref.as_non_null)
  (func (export "read") (param (ref $box)) (result i32)
    local.get 0
    struct.get $box 0))
