(module
  (import "" "g" (global $g exnref))
  (import "" "t" (tag $t (param funcref)))
  (table 1 funcref)
  (func (export "f") (result i32)
    i32.const 99)
  (func (export "read") (result i32)
    i32.const 0
    (block $catch (result funcref)
      (try_table (catch $t $catch)
        (throw_ref
          (global.get $g)))
      unreachable)
    table.set 0
    (call_indirect (result i32)
      (i32.const 0))))
