(module
  (type $box (struct (field exnref)))
  (tag $wrap (param (ref null $box)))
  (global $last (mut (ref null $box))
    (ref.null $box))
  (func (export "wrap")
    (global.set $last
      (struct.new $box
        (block $h (result exnref)
          (try_table (catch_all_ref $h)
            (throw $wrap
              (global.get $last)))
          unreachable))))
  (func $previous (param (ref null $box)) (result (ref null $box))
    (block $h (result (ref null $box))
      (try_table (catch $wrap $h)
        (throw_ref
          (struct.get $box 0
            (local.get 0))))
      unreachable))
  (func (export "read") (result i32)
    (ref.is_null
      (call $previous
        (call $previous
          (global.get $last))))))
