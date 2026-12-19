(module (memory 1)
        (func (export "use") (memory.init 0 (i32.const 0) (i32.const 0) (i32.const 1)))
        (data (i32.add (i32.sub (i32.const 2) (i32.const 2)) (i32.const 0)) "a")
