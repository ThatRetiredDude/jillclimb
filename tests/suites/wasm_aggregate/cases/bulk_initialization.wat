(module
  (type $s (struct (field i32)))
  (memory 1)
  (data "c")
  (global (export "g") (mut i32)
    (i32.const 1))
  (func (export "run")
    (local i32)
    i32.const 0
    i32.const 0
    i32.const 1
    memory.init 0
    i32.const 0
    i32.load
    struct.new $s
    struct.get $s 0
    global.set 0))
