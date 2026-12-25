//! Tax rates by country, state and postcode (Magento_Tax), and the states
//! that addresses can name (Magento_Directory). One rate applies: that of the
//! smallest place the address is in, a state before a postcode, as in Magento.
use std::collections::BTreeMap;
use std::sync::OnceLock;

use larust_support::orm::{pool, sqlx};
use larust_support::serde_json;

use super::{ApiError, ApiResult};

type Tx<'a> = sqlx::Transaction<'a, sqlx::Any>;
pub const ONE: i64 = 1_000_000;

/// Code and name of every state, for the countries whose states are known.
pub fn regions(country: &str) -> Option<&'static BTreeMap<String, String>> {
    static ALL: OnceLock<BTreeMap<String, BTreeMap<String, String>>> = OnceLock::new();
    ALL.get_or_init(|| serde_json::from_str(include_str!("../../config/regions.json")).expect("config/regions.json is part of the build"))
        .get(&country.to_uppercase())
}

/// (code, name) from `CA`, `US-CA` or `California`.
pub fn region(country: &str, text: &str) -> Option<(&'static str, &'static str)> {
    let text = text.trim();
    let code = text.split_once('-').filter(|(c, _)| c.eq_ignore_ascii_case(country)).map_or(text, |(_, code)| code);
    regions(country)?
        .iter()
        .find(|(c, name)| c.eq_ignore_ascii_case(code) || name.to_lowercase() == text.to_lowercase())
        .map(|(c, name)| (c.as_str(), name.as_str()))
}

/// The state of an address, both empty when it names none. A name is kept as
/// it is where the states are not known. It may only be missing where no rate
/// depends on it, or the tax would be wrong without anyone noticing.
pub async fn address_region(country: &str, code: Option<&str>, name: Option<&str>) -> ApiResult<(String, String)> {
    let given = [code, name].into_iter().flatten().map(str::trim).find(|v| !v.is_empty());
    match given {
        Some(text) if text.len() > 200 => Err(ApiError::bad_request("The state is not valid for this country.")),
        Some(text) if regions(country).is_none() => Ok((String::new(), text.into())),
        Some(text) => region(country, text)
            .map(|(c, n)| (c.into(), n.into()))
            .ok_or_else(|| ApiError::bad_request("The state is not valid for this country.")),
        None => {
            let (needed,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM tax_rates WHERE country_id = $1 AND region <> '*'")
                .bind(country)
                .fetch_one(pool()?)
                .await?;
            if needed > 0 { Err(ApiError::bad_request("Choose a state or province.")) } else { Ok(Default::default()) }
        }
    }
}

/// Where a rate applies.
#[derive(Debug, PartialEq)]
pub struct Place {
    pub country: &'static str,
    pub region: String,
    pub postcode: String,
    pub range: Option<(i64, i64)>,
}

fn whole(text: &str) -> Option<i64> {
    (!text.is_empty() && text.len() <= 12 && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().ok()).flatten()
}

impl Place {
    /// `region` and `postcode` may be empty or `*` for all; a postcode may also
    /// be a beginning, `902*`, or a range, `90001-90099`.
    pub fn read(country: &str, region_text: &str, postcode: &str) -> Result<Place, &'static str> {
        let country = super::exchange::country(country).ok_or("unknown country")?;
        let region = match region_text.trim() {
            "" | "*" => "*",
            _ if regions(country).is_none() => return Err("the states of this country are not known, use postcodes"),
            text => region(country, text).ok_or("unknown state")?.0,
        };
        let postcode = match postcode.trim().to_uppercase() {
            text if text.is_empty() => "*".to_string(),
            text => text,
        };
        let start = postcode.strip_suffix('*').unwrap_or(&postcode);
        if postcode.len() > 20 || !start.chars().all(|c| c.is_ascii_alphanumeric() || c == ' ' || c == '-') {
            return Err("the postcode must be like 90210, 902* or 90001-90099");
        }
        // 90001-1234 is one long ZIP code and not a range.
        let range = postcode.split_once('-').and_then(|(a, b)| Some((whole(a.trim())?, whole(b.trim())?))).filter(|(a, b)| a <= b);
        let postcode = if range.is_some() { postcode.replace(' ', "") } else { postcode };
        Ok(Place { country, region: region.into(), postcode, range })
    }
}

/// The rate for goods that go to an address, in millionths.
pub async fn rate(tx: &mut Tx<'_>, country: &str, region: &str, postcode: &str) -> ApiResult<i64> {
    let mut postcode = postcode.trim().to_uppercase();
    // The first half of a long ZIP code says where it is.
    if country.eq_ignore_ascii_case("US") && postcode.len() == 10 && postcode.as_bytes()[5] == b'-' {
        postcode.truncate(5);
    }
    let found: Option<(i64,)> = sqlx::query_as(
        "SELECT rate_ppm FROM tax_rates WHERE country_id = $1 AND region IN ('*', $2) \
         AND CASE WHEN zip_from IS NOT NULL THEN COALESCE($4 BETWEEN zip_from AND zip_to, FALSE) \
             WHEN right(postcode, 1) = '*' THEN starts_with($3, left(postcode, -1)) ELSE postcode = $3 END \
         ORDER BY region = '*', CASE WHEN zip_from IS NOT NULL THEN 1 WHEN postcode = '*' THEN 3 \
             WHEN right(postcode, 1) = '*' THEN 2 ELSE 0 END, zip_to - zip_from, length(postcode) DESC, id LIMIT 1",
    )
    .bind(country)
    .bind(region)
    .bind(&postcode)
    .bind(whole(&postcode))
    .fetch_optional(&mut **tx)
    .await?;
    Ok(found.map_or(0, |(ppm,)| ppm))
}

/// A percentage in millionths.
pub fn parse(text: &str) -> Option<i64> {
    let value = text.trim().parse::<f64>().ok().filter(|v| (0.0..=100.0).contains(v))?;
    Some((value * 10_000.0).round() as i64)
}

pub fn percent(ppm: i64) -> f64 {
    ppm as f64 / 10_000.0
}

/// Adds the rate, or changes the one for the same place. True when it is new.
pub async fn save(tx: &mut Tx<'_>, place: &Place, ppm: i64) -> ApiResult<bool> {
    let (new,): (i64,) = sqlx::query_as(
        "INSERT INTO tax_rates (country_id, region, postcode, zip_from, zip_to, rate_ppm) VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (country_id, region, postcode) DO UPDATE SET rate_ppm = excluded.rate_ppm RETURNING (xmax = 0)::INT::BIGINT",
    )
    .bind(place.country)
    .bind(&place.region)
    .bind(&place.postcode)
    .bind(place.range.map(|r| r.0))
    .bind(place.range.map(|r| r.1))
    .bind(ppm)
    .fetch_one(&mut **tx)
    .await?;
    Ok(new == 1)
}

pub type Row = (i64, String, String, String, Option<i64>, Option<i64>, i64);

pub async fn all() -> ApiResult<Vec<Row>> {
    Ok(sqlx::query_as(
        "SELECT id, country_id::TEXT, region, postcode, zip_from, zip_to, rate_ppm FROM tax_rates ORDER BY country_id, region, postcode",
    )
    .fetch_all(pool()?)
    .await?)
}
