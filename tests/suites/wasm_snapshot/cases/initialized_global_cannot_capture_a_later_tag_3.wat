(module
  (import "" "g" (global $g exnref))
  (tag $second (export "second"))
  (func (export "read") (result i32)
    (block $old
      (block $new
        (try_table (catch $second $new) (catch_all $old)
          (throw_ref
            (global.get $g)))
        unreachable)
      (return
        (i32.const 99)))
    (i32.const 7)))
