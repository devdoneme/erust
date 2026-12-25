//! Currency arithmetic. Every amount is an integer number of hundredths, also
//! for currencies without decimals, whose amounts are multiples of 100.
pub const ONE: i64 = 1_000_000_000_000;

const NO_DECIMALS: [&str; 16] = [
    "BIF", "CLP", "DJF", "GNF", "ISK", "JPY", "KMF", "KRW", "PYG", "RWF", "UGX", "VND", "VUV", "XAF", "XOF", "XPF",
];

const SYMBOLS: [(&str, &str); 9] = [
    ("USD", "$"), ("EUR", "€"), ("GBP", "£"), ("JPY", "¥"), ("VND", "₫"), ("KRW", "₩"), ("INR", "₹"),
    ("TWD", "NT$"), ("CNY", "CN¥"),
];

pub fn is_code(code: &str) -> bool {
    code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase())
}

/// The smallest amount of this currency: 1 cent, or 1 yen (100 hundredths).
pub fn unit(code: &str) -> i64 {
    if NO_DECIMALS.contains(&code) { 100 } else { 1 }
}

/// Rounds half away from zero to a multiple of `unit`.
pub fn round(cents: i64, unit: i64) -> i64 {
    ratio(cents, 1, 1, unit)
}

/// `cents * num / den`, rounded half away from zero to a multiple of `unit`.
pub fn ratio(cents: i64, num: i64, den: i64, unit: i64) -> i64 {
    let (top, bottom) = (i128::from(cents) * i128::from(num), i128::from(den) * i128::from(unit));
    let steps = (top.abs() * 2 + bottom) / (bottom * 2) * top.signum();
    i64::try_from(steps * i128::from(unit)).unwrap_or(i64::MAX)
}

pub fn symbol(code: &str) -> &str {
    SYMBOLS.iter().find(|s| s.0 == code).map_or(code, |s| s.1)
}

/// `$12.50`, `¥1200`, `CHF 12.50`, and `850.000 ₫` as Vietnam writes it.
pub fn format(cents: i64, code: &str) -> String {
    let (sign, amount) = if cents < 0 { ("-", cents.unsigned_abs()) } else { ("", cents.unsigned_abs()) };
    let space = if SYMBOLS.iter().any(|s| s.0 == code) { "" } else { " " };
    let whole = amount / 100;
    if code == "VND" {
        let digits = whole.to_string();
        let mut grouped = String::new();
        for (i, digit) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i) % 3 == 0 {
                grouped.push('.');
            }
            grouped.push(digit);
        }
        return format!("{sign}{grouped} ₫");
    }
    let symbol = symbol(code);
    if unit(code) == 100 && amount % 100 == 0 {
        format!("{sign}{symbol}{space}{whole}")
    } else {
        format!("{sign}{symbol}{space}{whole}.{:02}", amount % 100)
    }
}
