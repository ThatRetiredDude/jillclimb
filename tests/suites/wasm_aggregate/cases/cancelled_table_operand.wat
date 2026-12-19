(module
  (table 1 funcref)
  (elem declare func $set)
  (func $set (export "set")
    (local i32 i32 i32 i32)
    (table.set 0
      (i32.const 1)
      (ref.func $set))))
