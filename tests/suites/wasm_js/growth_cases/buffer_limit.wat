(module
  (memory $a (export "a") 1 2)
  (memory $b (export "b") 1 2)
  (func (export "grow")
    i32.const 1
    memory.grow $a
    drop
    i32.const 0
    memory.grow $b
    drop)
  (func (export "size") (result i32)
    memory.size $a))
