//! Encoding of decimal strings into the `ValueProto` bytes of `NUMERIC` and
//! `BIGNUMERIC`: a little-endian two's-complement integer holding the value
//! scaled by `10^scale`, in the fewest bytes that keep its sign.

use crate::error::Error;

/// `NUMERIC` has 9 fractional digits and fits in 128 bits.
pub const NUMERIC_SCALE: usize = 9;
pub const NUMERIC_BYTES: usize = 16;
/// `BIGNUMERIC` has 38 fractional digits and fits in 256 bits.
pub const BIGNUMERIC_SCALE: usize = 38;
pub const BIGNUMERIC_BYTES: usize = 32;

fn invalid(text: &str, why: &str) -> Error {
    Error::Protocol(format!("invalid decimal default {text:?}: {why}"))
}

/// Encodes `text` (`[+-]digits[.digits]`, at most `scale` fractional digits)
/// as a `width`-byte signed integer scaled by `10^scale`.
pub fn encode(text: &str, scale: usize, width: usize) -> Result<Vec<u8>, Error> {
    let (negative, unsigned) = text.strip_prefix('-').map_or_else(
        || (false, text.strip_prefix('+').unwrap_or(text)),
        |rest| (true, rest),
    );
    let (integer, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    if integer.is_empty() && fraction.is_empty() {
        return Err(invalid(text, "no digits"));
    }
    if !integer
        .chars()
        .chain(fraction.chars())
        .all(|c| c.is_ascii_digit())
    {
        return Err(invalid(text, "expected digits with an optional fraction"));
    }
    let padding = scale
        .checked_sub(fraction.len())
        .ok_or_else(|| invalid(text, "more fractional digits than the type's scale"))?;

    // Magnitude, little-endian, as `magnitude * 10 + digit` per digit.
    let mut magnitude = vec![0_u8; width];
    let digits = integer
        .chars()
        .chain(fraction.chars())
        .chain(std::iter::repeat_n('0', padding));
    for digit in digits {
        let digit = digit
            .to_digit(10)
            .ok_or_else(|| invalid(text, "not a digit"))?;
        let mut carry = u16::try_from(digit).map_err(|_| invalid(text, "digit out of range"))?;
        for limb in &mut magnitude {
            let value = u16::from(*limb)
                .checked_mul(10)
                .and_then(|v| v.checked_add(carry))
                .ok_or_else(|| invalid(text, "overflow"))?;
            let [low, high] = value.to_le_bytes();
            *limb = low;
            carry = u16::from(high);
        }
        if carry != 0 {
            return Err(invalid(text, "value out of range"));
        }
    }

    // The sign bit must stay clear, except for the one value -2^(8*width-1).
    if let [.., top] = magnitude.as_slice()
        && top & 0x80 != 0
    {
        let is_min =
            negative && *top == 0x80 && magnitude.iter().rev().skip(1).all(|limb| *limb == 0);
        if !is_min {
            return Err(invalid(text, "value out of range"));
        }
    }
    if negative {
        let mut carry = true;
        for limb in &mut magnitude {
            let (sum, overflow) = (!*limb).overflowing_add(u8::from(carry));
            *limb = sum;
            carry = overflow;
        }
    }
    while let [.., prev, last] = magnitude.as_slice() {
        let redundant = (*last == 0x00 && prev & 0x80 == 0) || (*last == 0xFF && prev & 0x80 != 0);
        if !redundant {
            break;
        }
        magnitude.pop();
    }
    Ok(magnitude)
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    fn numeric(text: &str) -> Result<Vec<u8>, Error> {
        encode(text, NUMERIC_SCALE, NUMERIC_BYTES)
    }

    #[test]
    fn encodes_scaled_little_endian_twos_complement() {
        assert_eq!(numeric("0").unwrap(), [0x00]);
        assert_eq!(numeric("0.000000001").unwrap(), [0x01]);
        assert_eq!(numeric("-0.000000001").unwrap(), [0xFF]);
        // 1.5 * 10^9 = 0x59682F00
        assert_eq!(numeric("1.5").unwrap(), [0x00, 0x2F, 0x68, 0x59]);
        // 127 needs no extra sign byte, 128 does.
        assert_eq!(encode("127", 0, 4).unwrap(), [0x7F]);
        assert_eq!(encode("128", 0, 4).unwrap(), [0x80, 0x00]);
        assert_eq!(encode("-128", 0, 4).unwrap(), [0x80]);
        assert_eq!(encode("-129", 0, 4).unwrap(), [0x7F, 0xFF]);
        assert_eq!(encode(".5", 1, 4).unwrap(), [0x05]);
        assert_eq!(encode("+7", 0, 4).unwrap(), [0x07]);
    }

    #[test]
    fn encodes_bignumeric_across_32_bytes() {
        let big = |text| encode(text, BIGNUMERIC_SCALE, BIGNUMERIC_BYTES).unwrap();
        assert_eq!(big("-0.00000000000000000000000000000000000001"), [0xFF]);
        assert_eq!(
            big("1"),
            [
                0x00, 0x00, 0x00, 0x00, 0x40, 0x22, 0x8A, 0x09, 0x7A, 0xC4, 0x86, 0x5A, 0xA8, 0x4C,
                0x3B, 0x4B
            ],
        );
        assert_eq!(
            big("-1.5"),
            [
                0x00, 0x00, 0x00, 0x00, 0xA0, 0xCC, 0xB0, 0xF1, 0x48, 0xD9, 0x35, 0x78, 0x03, 0x0D,
                0x27, 0x8F
            ],
        );
        assert_eq!(
            big("12345678901234567890123456789012345678"),
            [
                0x00, 0x00, 0x00, 0x00, 0x80, 0x2F, 0x99, 0x04, 0x28, 0x48, 0x36, 0xC3, 0xF3, 0xA5,
                0x79, 0x06, 0xFC, 0x30, 0xD9, 0x89, 0x36, 0x94, 0x41, 0x03, 0xB1, 0x32, 0x68, 0x1D,
                0x9C, 0xBD, 0xBA, 0x02,
            ],
        );
    }

    #[test]
    fn rejects_malformed_and_out_of_range_text() {
        for text in [
            "",
            ".",
            "-",
            "abc",
            "1.2.3",
            "--1",
            "1e5",
            "0.0000000001",
            " 1",
        ] {
            assert!(numeric(text).is_err(), "{text:?}");
        }
        assert!(encode("2147483648", 0, 4).is_err());
        assert!(encode("2147483647", 0, 4).is_ok());
        assert!(encode("-2147483648", 0, 4).is_ok());
        assert!(encode("-2147483649", 0, 4).is_err());
    }
}
