(module
  (type $s (struct))
  (import "host" "result" (func $result (param i32) (result f64)))
  (global (export "g") i32
    (i32.const 0))
  (func (export "accept") (param anyref))
  (func (export "struct") (result (ref $s))
    struct.new $s)
  (func (export "echo") (param i32) (result f64)
    local.get 0
    call $result)
  (func (export "null")
    ref.null exn
    throw_ref))
