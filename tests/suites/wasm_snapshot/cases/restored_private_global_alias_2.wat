(module
  (import "" "g" (global (mut i32)))
  (func (export "set")
    (global.set 0
      (i32.const 42))))
