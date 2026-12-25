//! Time-based one-time passwords (RFC 6238) as authenticator apps make them:
//! six digits, a new code every 30 seconds.
use hmac::{Hmac, Mac};
use sha1::Sha1;

use super::token::now;

const SECONDS: i64 = 30;
const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// A new secret: 160 random bits in base 32.
pub fn secret() -> String {
    let mut bytes = [0u8; 20];
    getrandom::fill(&mut bytes).expect("the system's random numbers");
    bytes.chunks(5).flat_map(|five| {
        let bits = five.iter().fold(0u64, |all, b| all << 8 | u64::from(*b));
        (0..8).rev().map(move |i| char::from(ALPHABET[(bits >> (i * 5) & 31) as usize]))
    }).collect()
}

fn decoded(secret: &str) -> Option<Vec<u8>> {
    let (mut bits, mut count, mut out) = (0u32, 0, Vec::new());
    for c in secret.bytes() {
        bits = bits << 5 | ALPHABET.iter().position(|a| *a == c)? as u32;
        count += 5;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count & 255) as u8);
            bits &= (1 << count) - 1;
        }
    }
    Some(out)
}

pub fn code(secret: &str, step: i64) -> Option<String> {
    let mut mac = Hmac::<Sha1>::new_from_slice(&decoded(secret)?).ok()?;
    mac.update(&step.to_be_bytes());
    let hash = mac.finalize().into_bytes();
    let at = usize::from(hash[19] & 15);
    let number = u32::from_be_bytes([hash[at] & 127, hash[at + 1], hash[at + 2], hash[at + 3]]);
    Some(format!("{:06}", number % 1_000_000))
}

/// The time step a code is for: this one or a neighbour, as clocks differ.
pub fn step_of(secret: &str, typed: &str) -> Option<i64> {
    let typed: String = typed.chars().filter(|c| !c.is_whitespace()).collect();
    let current = now() / SECONDS;
    // Always all three, and every digit, so the time taken tells nothing.
    [current, current - 1, current + 1].into_iter().fold(None, |found, step| {
        let right = code(secret, step).is_some_and(|c| {
            c.len() == typed.len() && c.bytes().zip(typed.bytes()).fold(0, |d, (a, b)| d | (a ^ b)) == 0
        });
        if right { found.or(Some(step)) } else { found }
    })
}

/// A picture for the app to scan, as an address for `<img>`.
pub fn picture(secret: &str, account: &str, shop: &str) -> String {
    let mut link = reqwest::Url::parse("otpauth://totp/").expect("a constant address");
    link.set_path(&format!("/{}:{}", shop.replace(':', " "), account));
    // Apps read a space only as %20.
    let issuer: String = shop.bytes().map(|b| if b.is_ascii_alphanumeric() { char::from(b).to_string() } else { format!("%{b:02X}") }).collect();
    link.set_query(Some(&format!("secret={secret}&issuer={issuer}&algorithm=SHA1&digits=6&period=30")));
    let Ok(qr) = qrcode::QrCode::with_error_correction_level(link.as_str(), qrcode::EcLevel::M) else { return String::new() };
    let size = qr.width();
    let dots: String = qr.to_colors().iter().enumerate().filter(|(_, color)| **color == qrcode::Color::Dark)
        .map(|(i, _)| format!("M{},{}h1v1h-1z", i % size + 4, i / size + 4)).collect();
    let side = size + 8;
    let svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {side} {side}\" shape-rendering=\"crispEdges\"><path fill=\"#fff\" d=\"M0,0h{side}v{side}H0z\"/><path d=\"{dots}\"/></svg>");
    use base64::Engine;
    format!("data:image/svg+xml;base64,{}", base64::engine::general_purpose::STANDARD.encode(svg))
}

#[test]
fn codes_are_those_of_the_rfc() {
    // RFC 6238, appendix B: "12345678901234567890", the last six digits.
    let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    for (time, expected) in [(59, "287082"), (1_111_111_109, "081804"), (20_000_000_000, "353130")] {
        assert_eq!(code(secret, time / SECONDS).as_deref(), Some(expected));
    }
    let own = self::secret();
    let step = now() / SECONDS;
    assert_eq!((own.len(), decoded(&own).map(|d| d.len())), (32, Some(20)));
    assert!(step_of(&own, &code(&own, step - 1).unwrap()).is_some() && step_of(&own, &code(&own, step - 9).unwrap()).is_none());
    assert!(step_of(&own, "").is_none());
}
