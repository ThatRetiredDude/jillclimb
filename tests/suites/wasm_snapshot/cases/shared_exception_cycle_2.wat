(module
  (type $a (array (mut exnref)))
  (type $box (struct (field exnref)))
  (import "p" "wrap" (tag $wrap (param (ref $a))))
  (import "p" "box" (global $box (mut (ref null $box))))
  (func (export "seed")
    (local $a (ref null $a)) (local $e exnref)
    (local.set $a
      (array.new_default $a
        (i32.const 1)))
    (local.set $e
      (block $h (result exnref)
        (try_table (catch_all_ref $h)
          (throw $wrap
            (ref.as_non_null
              (local.get $a))))
        unreachable))
    (array.set $a
      (local.get $a)
      (i32.const 0)
      (local.get $e))
    (global.set $box
      (struct.new $box
        (local.get $e))))
  (func $open (param exnref) (result (ref $a))
    (block $h (result (ref $a))
      (try_table (catch $wrap $h)
        (throw_ref
          (local.get 0)))
      unreachable))
  (func (export "read") (result i32)
    (local $a (ref null $a))
    (local.set $a
      (call $open
        (struct.get $box 0
          (global.get $box))))
    (ref.eq
      (local.get $a)
      (call $open
        (array.get $a
          (local.get $a)
          (i32.const 0))))))
