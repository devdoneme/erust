//! Magento_Captcha: a picture of letters that a person has to type. The code
//! waits in the session, is good for one try, and only for some minutes.
use larust_http::session::Session;
use larust_support::orm::{pool, sqlx};
use serde::{Deserialize, Serialize};

use super::token::now;
use super::{admin, audit, store, ApiError, ApiResult};

/// Magento's names for the forms.
pub const LOGIN: &str = "user_login";
pub const CREATE: &str = "user_create";
pub const FORGOT: &str = "user_forgotpassword";
pub const CONTACT: &str = "contact_us";
pub const ADMIN_LOGIN: &str = "backend_login";
pub const ADMIN_FORGOT: &str = "backend_forgotpassword";
pub const SHOP_FORMS: [&str; 4] = [LOGIN, CREATE, FORGOT, CONTACT];
pub const ADMIN_FORMS: [&str; 2] = [ADMIN_LOGIN, ADMIN_FORGOT];

/// Failures are forgotten after this long.
const REMEMBER_SECONDS: i64 = 1800;

fn area(form: &str) -> &'static str {
    if ADMIN_FORMS.contains(&form) { "admin" } else { "customer" }
}

async fn setting(form: &str, name: &str) -> ApiResult<Option<String>> {
    let path = format!("{}/captcha/{name}", area(form));
    if area(form) == "admin" {
        return admin::setting(&path).await;
    }
    Ok(store::current().await?.config(&path).map(str::to_string))
}

async fn number(form: &str, name: &str, default: i64) -> ApiResult<i64> {
    Ok(setting(form, name).await?.and_then(|v| v.parse().ok()).unwrap_or(default))
}

fn name(login: &str) -> String {
    login.trim().to_lowercase().chars().take(254).collect()
}

/// Whether the form shows a picture now. Signing in, by default, only asks
/// after three failures for the same name.
pub async fn needed(form: &str, login: &str) -> ApiResult<bool> {
    if setting(form, "enable").await?.as_deref() == Some("0") {
        return Ok(false);
    }
    let default = if area(form) == "admin" { "backend_login,backend_forgotpassword" } else { "user_login,user_forgotpassword" };
    let forms = setting(form, "forms").await?.unwrap_or_else(|| default.into());
    if !forms.split(',').any(|f| f.trim() == form) {
        return Ok(false);
    }
    if ![LOGIN, ADMIN_LOGIN].contains(&form) || setting(form, "mode").await?.as_deref() == Some("always") {
        return Ok(true);
    }
    let (by_name, by_ip): (i64, i64) = sqlx::query_as(
        "SELECT COALESCE(MAX(count) FILTER (WHERE kind = $1 AND value = $2), 0), COALESCE(MAX(count) FILTER (WHERE kind = 'ip' AND value = $3), 0) \
         FROM captcha_log WHERE updated_at > unixepoch() - $4",
    )
    .bind(area(form))
    .bind(name(login))
    .bind(audit::ip())
    .bind(REMEMBER_SECONDS)
    .fetch_one(pool()?)
    .await?;
    Ok(by_name >= number(form, "failed_attempts_login", 3).await? || by_ip >= number(form, "failed_attempts_ip", 1000).await?)
}

/// Counts a failed sign-in.
pub async fn failed(form: &str, login: &str) -> ApiResult<()> {
    for (kind, value) in [(area(form), name(login)), ("ip", audit::ip())] {
        if value.is_empty() {
            continue;
        }
        sqlx::query(
            "INSERT INTO captcha_log (kind, value) VALUES ($1, $2) ON CONFLICT (kind, value) DO UPDATE SET updated_at = unixepoch(), \
             count = CASE WHEN captcha_log.updated_at > unixepoch() - $3 THEN captcha_log.count + 1 ELSE 1 END",
        )
        .bind(kind)
        .bind(value)
        .bind(REMEMBER_SECONDS)
        .execute(pool()?)
        .await?;
    }
    Ok(())
}

pub async fn succeeded(form: &str, login: &str) -> ApiResult<()> {
    sqlx::query("DELETE FROM captcha_log WHERE kind = $1 AND value = $2").bind(area(form)).bind(name(login)).execute(pool()?).await?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Shown {
    code: String,
    at: i64,
}

fn key(form: &str) -> String {
    format!("captcha_{form}")
}

/// Refuses a form that needs the letters and has not got them right.
pub async fn check(session: &Session, form: &str, login: &str, typed: Option<&str>) -> ApiResult<()> {
    if !needed(form, login).await? {
        return Ok(());
    }
    // Taken out first: each picture is good for one try.
    let shown: Option<Shown> = larust_http::session::take(session, &key(form)).await.ok().flatten();
    let minutes = number(form, "timeout", 7).await?;
    let typed = typed.unwrap_or_default().trim().to_uppercase();
    match shown {
        Some(s) if s.code == typed && now() - s.at <= minutes * 60 => Ok(()),
        _ => Err(ApiError::bad_request("Incorrect CAPTCHA.")),
    }
}

/// For a page with the form on it: makes a code if one is needed. Done with
/// the page and not with its picture, as pictures loaded at the same time
/// would overwrite each other's session.
pub async fn show(session: &Session, form: &str, login: &str) -> ApiResult<bool> {
    let needed = needed(form, login).await?;
    if needed {
        renew(session, form).await?;
    }
    Ok(needed)
}

async fn renew(session: &Session, form: &str) -> ApiResult<()> {
    let mut random = Random::new();
    let code: String = (0..5).map(|_| LETTERS[random.below(LETTERS.len())].0).collect();
    session.insert(&key(form), Shown { code, at: now() }).await.map_err(|_| ApiError::bad_request("Could not start the session."))
}

/// The form's picture as a PNG, on demand with another code.
pub async fn picture(session: &Session, form: &str, another: bool) -> ApiResult<Vec<u8>> {
    let gone = || ApiError::not_found("Page not found.");
    if !SHOP_FORMS.contains(&form) && !ADMIN_FORMS.contains(&form) {
        return Err(gone());
    }
    if another && session.get::<Shown>(&key(form)).await.ok().flatten().is_some() {
        renew(session, form).await?;
    }
    let shown: Shown = session.get(&key(form)).await.ok().flatten().ok_or_else(gone)?;
    Ok(draw(&shown.code, &mut Random::new()))
}

struct Random(Vec<u8>);

impl Random {
    fn new() -> Self {
        Self(Vec::new())
    }
    fn below(&mut self, end: usize) -> usize {
        (self.unit() * end as f32) as usize % end
    }
    /// 0 to 1.
    fn unit(&mut self) -> f32 {
        if self.0.len() < 2 {
            self.0 = vec![0; 512];
            getrandom::fill(&mut self.0).expect("the system's random numbers");
        }
        let (a, b) = (self.0.pop().unwrap_or(0), self.0.pop().unwrap_or(0));
        f32::from(u16::from_be_bytes([a, b])) / 65_536.0
    }
    fn between(&mut self, low: f32, high: f32) -> f32 {
        low + self.unit() * (high - low)
    }
}

type Strokes = &'static [&'static [(f32, f32)]];

/// Letters as strokes in a field of 4 by 6. Those that look alike are left out.
const LETTERS: [(char, Strokes); 20] = [
    ('A', &[&[(0., 6.), (2., 0.), (4., 6.)], &[(0.8, 4.), (3.2, 4.)]]),
    ('C', &[&[(4., 1.), (3., 0.), (1., 0.), (0., 1.5), (0., 4.5), (1., 6.), (3., 6.), (4., 5.)]]),
    ('E', &[&[(4., 0.), (0., 0.), (0., 6.), (4., 6.)], &[(0., 3.), (3., 3.)]]),
    ('F', &[&[(4., 0.), (0., 0.), (0., 6.)], &[(0., 3.), (3., 3.)]]),
    ('H', &[&[(0., 0.), (0., 6.)], &[(4., 0.), (4., 6.)], &[(0., 3.), (4., 3.)]]),
    ('J', &[&[(3.5, 0.), (3.5, 4.5), (2.5, 6.), (1., 6.), (0., 4.8)]]),
    ('K', &[&[(0., 0.), (0., 6.)], &[(4., 0.), (0., 3.4), (4., 6.)]]),
    ('L', &[&[(0., 0.), (0., 6.), (3.8, 6.)]]),
    ('M', &[&[(0., 6.), (0., 0.), (2., 3.), (4., 0.), (4., 6.)]]),
    ('N', &[&[(0., 6.), (0., 0.), (4., 6.), (4., 0.)]]),
    ('P', &[&[(0., 6.), (0., 0.), (3., 0.), (4., 1.), (4., 2.2), (3., 3.2), (0., 3.2)]]),
    ('R', &[&[(0., 6.), (0., 0.), (3., 0.), (4., 1.), (4., 2.2), (3., 3.2), (0., 3.2)], &[(2., 3.2), (4., 6.)]]),
    ('T', &[&[(0., 0.), (4., 0.)], &[(2., 0.), (2., 6.)]]),
    ('U', &[&[(0., 0.), (0., 4.5), (1., 6.), (3., 6.), (4., 4.5), (4., 0.)]]),
    ('W', &[&[(0., 0.), (1., 6.), (2., 2.5), (3., 6.), (4., 0.)]]),
    ('X', &[&[(0., 0.), (4., 6.)], &[(4., 0.), (0., 6.)]]),
    ('Y', &[&[(0., 0.), (2., 3.), (4., 0.)], &[(2., 3.), (2., 6.)]]),
    ('3', &[&[(0., 0.7), (1., 0.), (3., 0.), (4., 1.), (4., 2.), (3., 3.), (1.6, 3.)], &[(3., 3.), (4., 4.), (4., 5.), (3., 6.), (1., 6.), (0., 5.3)]]),
    ('4', &[&[(3., 6.), (3., 0.), (0., 4.), (4., 4.)]]),
    ('9', &[&[(4., 2.2), (3., 3.2), (1., 3.2), (0., 2.2), (0., 1.), (1., 0.), (3., 0.), (4., 1.), (4., 4.5), (3., 6.), (1., 6.)]]),
];

const WIDTH: usize = 220;
const HEIGHT: usize = 70;

/// Turned, leaning, waving letters with lines through them.
fn draw(code: &str, random: &mut Random) -> Vec<u8> {
    // (from, to, half the width of the line)
    let mut lines: Vec<((f32, f32), (f32, f32), f32)> = Vec::new();
    for (i, letter) in code.chars().enumerate() {
        let strokes = LETTERS.iter().find(|l| l.0 == letter).map(|l| l.1).unwrap_or_default();
        let (size, turn, lean) = (random.between(5.6, 7.0), random.between(-0.35, 0.35), random.between(-0.3, 0.3));
        let (cx, cy) = (28.0 + i as f32 * 41.0 + random.between(-4.0, 4.0), HEIGHT as f32 / 2.0 + random.between(-6.0, 6.0));
        let place = |(x, y): (f32, f32)| {
            let (x, y) = ((x - 2.0) * size * 0.95 - (y - 3.0) * lean * size, (y - 3.0) * size);
            (cx + x * turn.cos() - y * turn.sin(), cy + x * turn.sin() + y * turn.cos())
        };
        for stroke in strokes {
            lines.extend(stroke.windows(2).map(|p| (place(p[0]), place(p[1]), 1.9)));
        }
    }
    for _ in 0..3 {
        let y = |r: &mut Random| r.between(4.0, HEIGHT as f32 - 4.0);
        lines.push(((random.between(0.0, 60.0), y(random)), (random.between(150.0, 220.0), y(random)), 0.2));
    }
    for _ in 0..35 {
        let at = (random.between(0.0, WIDTH as f32), random.between(0.0, HEIGHT as f32));
        lines.push((at, at, 0.7));
    }
    let wave = (random.between(1.5, 3.0), random.between(14.0, 24.0), random.between(0.0, 6.0), random.between(0.0, 6.0));
    let mut pixels = vec![0u8; WIDTH * HEIGHT];
    for (i, pixel) in pixels.iter_mut().enumerate() {
        let (x, y) = ((i % WIDTH) as f32, (i / WIDTH) as f32);
        let p = (x + wave.0 * (y / wave.1 + wave.2).sin(), y + wave.0 * (x / wave.1 + wave.3).sin());
        let ink = lines.iter().map(|(a, b, half)| half + 0.7 - distance(p, *a, *b)).fold(0.0, f32::max).min(1.0);
        *pixel = (250.0 - ink * 205.0) as u8;
    }
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, WIDTH as u32, HEIGHT as u32);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    let written = encoder.write_header().and_then(|mut w| w.write_image_data(&pixels));
    debug_assert!(written.is_ok());
    png
}

/// From a point to a line between two others.
fn distance(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let long = dx * dx + dy * dy;
    let t = if long == 0.0 { 0.0 } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / long).clamp(0.0, 1.0) };
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
}

#[test]
fn pictures_differ_each_time() {
    let mut random = Random::new();
    let (one, two) = (draw("A3K9W", &mut random), draw("A3K9W", &mut random));
    assert!(one.starts_with(b"\x89PNG") && one != two);
}
