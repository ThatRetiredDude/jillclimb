(module
  (tag $t (param i32))
  (global (export "g") (mut i32)
    (i32.const 1))
  (func (export "run")
    block (result i32)
      try_table (catch $t 0)
        i32.const 99
        throw $t
      end
      unreachable
    end
    global.set 0))
