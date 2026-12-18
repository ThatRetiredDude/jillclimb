(module
  (type $unit (func))
  (type $base (sub (struct (field i32))))
  (type $child
    (sub $base
      (struct
        (field i32) (field i32))))
  (type $other (struct (field i64)))
  (func (export "child") (result (ref $child))
    struct.new_default $child)
  (func (export "other") (result (ref $other))
    struct.new_default $other)
  (func (export "accept") (param (ref $base) i32))
  (func (export "good") (type $unit))
  (func (export "bad") (param i32))
  (func (export "take") (param (ref null $unit) i32))
  (tag (export "tag") (param (ref null $unit) i32))
  (table (export "tab") i64 1 (ref null $unit)))
