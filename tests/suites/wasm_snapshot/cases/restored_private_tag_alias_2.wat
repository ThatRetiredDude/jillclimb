(module
  (import "" "public" (tag $t (param i32)))
  (import "" "raise" (func $f))
  (func (export "read") (result i32)
    (block $found (result i32)
      (block $other
        (try_table (catch $t $found) (catch_all $other)
          (call $f)))
      i32.const 0)))
