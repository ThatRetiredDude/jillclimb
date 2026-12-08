//! Project pre-rounded upstream decimal coefficients into ECMAScript strings.
//! Inputs describe `digits * 10^(point - digits.len())`. This test host
//! never derives the expected digits from the number under test.
#![forbid(unsafe_code)]

use std::fmt;

struct Coefficient<'a> {
    digits: &'a str,
    point: i32,
}

impl<'a> Coefficient<'a> {
    fn new(digits: &'a str, point: i32) -> Result<Self, InvalidDecimal> {
        if !(-323..=309).contains(&point) {
            return Err(InvalidDecimal::Point);
        }
        if digits.is_empty()
            || digits.starts_with('0')
            || digits.ends_with('0')
            || !digits.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(InvalidDecimal::Digits);
        }
        Ok(Self { digits, point })
    }

    fn render(&self, width: usize, exponential: bool) -> Result<String, InvalidDecimal> {
        if self.digits.len() > width {
            return Err(InvalidDecimal::Digits);
        }
        let mut output = format!("{:0<width$}", self.digits);
        if exponential {
            if width > 1 {
                output.insert(1, '.');
            }
            output.push_str(&format!("e{:+}", self.point - 1));
        } else if self.point <= 0 {
            let leading = "0".repeat(self.point.unsigned_abs() as usize);
            output = format!("0.{leading}{output}");
        } else {
            let point = self.point as usize;
            if point < width {
                output.insert(point, '.');
            } else {
                output.extend(std::iter::repeat_n('0', point - width));
            }
        }
        Ok(output)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidDecimal {
    Digits,
    Point,
    Precision,
}

impl fmt::Display for InvalidDecimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Digits => "invalid decimal coefficient",
            Self::Point => "invalid decimal point",
            Self::Precision => "invalid requested precision",
        })
    }
}

impl std::error::Error for InvalidDecimal {}

/// `Number::toString`, radix 10. Binary64 requires at most 17 significant digits.
pub fn shortest(negative: bool, digits: &str, point: i32) -> Result<String, InvalidDecimal> {
    if digits == "0" && point == 1 {
        return Ok("0".into());
    }
    if digits.len() > 17 {
        return Err(InvalidDecimal::Digits);
    }
    let number = Coefficient::new(digits, point)?;
    let mut output = number.render(digits.len(), !(-5..=21).contains(&point))?;
    if negative {
        output.insert(0, '-');
    }
    Ok(output)
}

/// `Number.prototype.toFixed` on the positive, below-1e21 Gay inputs.
/// Gay mode 3 encodes a rounded zero as an empty coefficient at -places.
pub fn fixed(digits: &str, point: i32, places: u8) -> Result<String, InvalidDecimal> {
    if places > 100 {
        return Err(InvalidDecimal::Precision);
    }
    if !(-i32::from(places)..=21).contains(&point) {
        return Err(InvalidDecimal::Point);
    }
    if digits.is_empty() && point == -i32::from(places) {
        return if places == 0 {
            Ok("0".into())
        } else {
            Ok(format!("0.{}", "0".repeat(places.into())))
        };
    }
    let number = Coefficient::new(digits, point)?;
    number.render((point + i32::from(places)) as usize, false)
}

/// `Number.prototype.toPrecision` on positive Gay inputs. The notation
/// threshold applies to the rounded exponent supplied by the fixture.
pub fn precision(digits: &str, point: i32, count: u8) -> Result<String, InvalidDecimal> {
    if !(1..=100).contains(&count) {
        return Err(InvalidDecimal::Precision);
    }
    let number = Coefficient::new(digits, point)?;
    number.render(count.into(), !(-5..=i32::from(count)).contains(&point))
}
