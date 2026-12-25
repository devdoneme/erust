//! Offline shipping carriers and payment methods, enabled by
//! `SHIPPING_METHODS` and `PAYMENT_METHODS`.
use larust_support::orm::sqlx;
use larust_support::serde_json::{json, Value};

use super::store::Store;
use super::{currency, ApiResult};
use crate::models::product::money;
use crate::modules::setting;

/// Magento's default Flat Rate: 5.00 per item.
pub const FLAT_RATE_CENTS_PER_ITEM: i64 = 500;

/// (carrier, method, carrier title, method title)
type Carrier = (&'static str, &'static str, &'static str, &'static str);

const CARRIERS: [Carrier; 3] = [
    ("flatrate", "flatrate", "Flat Rate", "Fixed"),
    ("freeshipping", "freeshipping", "Free Shipping", "Free"),
    ("tablerate", "bestway", "Best Way", "Table Rate"),
];

const PAYMENTS: [(&str, &str); 4] = [
    ("checkmo", "Check / Money order"),
    ("banktransfer", "Bank Transfer Payment"),
    ("cashondelivery", "Cash On Delivery"),
    ("purchaseorder", "Purchase Order"),
];

/// For orders with nothing to pay.
const FREE: (&str, &str) = ("free", "No Payment Information Required");

fn names(key: &str, default: &str) -> Vec<String> {
    let value = larust_support::config_env::env(key);
    let value = if value.trim().is_empty() { default } else { value.as_str() };
    value.split(',').map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).collect()
}

/// `{section}/{code}/active` in the store's settings, else the environment.
fn active(store: &Store, section: &str, code: &str, listed: &[String]) -> bool {
    match store.config(&format!("{section}/{code}/active")) {
        Some(value) => value == "1",
        None => listed.iter().any(|n| n == code),
    }
}

/// Where the environment lists a code; anything it does not list comes last.
fn position(listed: &[String], code: &str) -> usize {
    listed.iter().position(|n| n == code).unwrap_or(listed.len())
}

/// Enabled carriers, in the configured order.
pub fn carriers(store: &Store) -> Vec<Carrier> {
    let listed = names("SHIPPING_METHODS", "flatrate");
    let mut found: Vec<Carrier> =
        CARRIERS.iter().filter(|c| active(store, "carriers", c.0, &listed)).copied().collect();
    found.sort_by_key(|c| position(&listed, c.0));
    found
}

/// A way to pay, as this store offers it.
pub struct Offer {
    pub code: &'static str,
    /// The shop's own title, or else Magento's.
    pub title: String,
    /// Only for orders to these countries; empty is everywhere.
    pub countries: Vec<String>,
    /// What the shopper has to know, as kept with the order: `title` when it
    /// is the shop's own, `instructions`, `payable_to` and `mailing_address`.
    pub info: Value,
}

impl Offer {
    fn read(store: &Store, code: &'static str, title: &str) -> Self {
        let set = |name: &str| store.config(&format!("payment/{code}/{name}")).map(str::trim).filter(|v| !v.is_empty());
        let countries = match set("allowspecific") {
            // None chosen is nowhere, as in Magento.
            Some("1") => set("specificcountry").unwrap_or("-").split(',').map(|c| c.trim().to_string()).collect(),
            _ => Vec::new(),
        };
        let mut info = larust_support::serde_json::Map::new();
        for name in ["title", "instructions", "payable_to", "mailing_address"] {
            if let Some(value) = set(name) {
                info.insert(name.into(), json!(value));
            }
        }
        Self { code, title: set("title").unwrap_or(title).into(), countries, info: Value::Object(info) }
    }

    pub fn is_for(&self, country: Option<&str>) -> bool {
        self.countries.is_empty() || country.is_some_and(|c| self.countries.iter().any(|own| own == c))
    }
}

/// What can pay for a cart with this total in the base currency, in the
/// store's order. As in Magento, nothing to pay leaves only `free`.
pub fn payments_for(store: &Store, grand_total: i64) -> Vec<Offer> {
    if grand_total == 0 {
        let on = store.config("payment/free/active") != Some("0");
        return on.then(|| Offer::read(store, FREE.0, FREE.1)).into_iter().collect();
    }
    let listed = names("PAYMENT_METHODS", "checkmo");
    let limit = |code: &str, name: &str| store.config_cents(&format!("payment/{code}/{name}")).filter(|cents| *cents > 0);
    let mut found: Vec<_> = PAYMENTS
        .iter()
        .filter(|p| active(store, "payment", p.0, &listed))
        .filter(|p| limit(p.0, "min_order_total").is_none_or(|least| grand_total >= least))
        .filter(|p| limit(p.0, "max_order_total").is_none_or(|most| grand_total <= most))
        .collect();
    found.sort_by_key(|p| {
        let order: Option<i64> = store.config(&format!("payment/{}/sort_order", p.0)).and_then(|v| v.parse().ok());
        (order.unwrap_or(0), position(&listed, p.0))
    });
    found.into_iter().map(|p| Offer::read(store, p.0, p.1)).collect()
}

/// Whether an order with nothing to pay is invoiced at once.
pub fn free_is_invoiced(store: &Store) -> bool {
    store.config("payment/free/order_status") == Some("processing")
}

/// Whether `payment/{code}/{name}` can be set to `value`.
pub fn is_payment_setting(code: &str, name: &str, value: &str) -> bool {
    if code != FREE.0 && !PAYMENTS.iter().any(|p| p.0 == code) {
        return false;
    }
    let text = |most: usize| !value.trim().is_empty() && value.chars().count() <= most;
    match (code, name) {
        (_, "active" | "allowspecific") => value == "0" || value == "1",
        (_, "title") => text(255) && !value.contains('\n'),
        (_, "specificcountry") => value.split(',').all(|c| super::exchange::country(c.trim()).is_some_and(|known| known == c.trim())),
        (_, "sort_order") => value.parse().is_ok_and(|v: i64| (0..=9999).contains(&v)),
        ("free", "order_status") => value == "pending" || value == "processing",
        ("free", _) => false,
        (_, "min_order_total" | "max_order_total") => value.parse::<f64>().is_ok_and(|v| (0.0..=1_000_000_000_000.0).contains(&v)),
        ("banktransfer" | "cashondelivery", "instructions") | ("checkmo", "mailing_address") => text(2000),
        ("checkmo", "payable_to") => text(255),
        _ => false,
    }
}

/// Whether `code` is a carrier, for checking settings.
pub fn is_carrier(code: &str) -> bool {
    CARRIERS.iter().any(|c| c.0 == code)
}

/// A misspelt method should stop the boot, not silently disappear.
pub fn validate() -> Result<(), larust_support::AppError> {
    let shipping = names("SHIPPING_METHODS", "flatrate");
    let payment = names("PAYMENT_METHODS", "checkmo");
    let unknown = shipping
        .iter()
        .find(|n| !CARRIERS.iter().any(|c| c.0 == n.as_str()))
        .or_else(|| payment.iter().find(|n| !PAYMENTS.iter().any(|p| p.0 == n.as_str())));
    match unknown {
        Some(name) => Err(larust_support::AppError::Config(
            format!("unknown name in SHIPPING_METHODS or PAYMENT_METHODS: {name}").into(),
        )),
        None => Ok(()),
    }
}

pub struct Rate {
    carrier: Carrier,
    pub cents: i64,
}

impl Rate {
    /// The form Magento stores on quotes and orders: `carrier_method`.
    pub fn code(&self) -> String {
        format!("{}_{}", self.carrier.0, self.carrier.1)
    }

    /// `amount` is in the shopper's currency, `base_amount` in the base one.
    pub fn to_magento(&self, store: &Store) -> Value {
        let (carrier_code, method_code, carrier_title, method_title) = self.carrier;
        json!({
            "carrier_code": carrier_code,
            "method_code": method_code,
            "carrier_title": carrier_title,
            "method_title": method_title,
            "amount": money(store.convert(self.cents)),
            "base_amount": money(self.cents),
            "available": true,
        })
    }
}

/// The most specific row wins, then the highest order value reached. A
/// postcode such as `70*` is for all that start with 70.
const TABLE_RATE: &str = "SELECT price_cents FROM shipping_tablerates WHERE country_id IN ($1, '*') AND min_subtotal_cents <= $3 \
    AND CASE WHEN right(postcode, 1) = '*' THEN starts_with(upper(COALESCE(btrim($2), '')) COLLATE \"C\", upper(left(postcode, -1)) COLLATE \"C\") \
        ELSE postcode = btrim($2) END \
    ORDER BY country_id = '*', right(postcode, 1) = '*', length(postcode) DESC, min_subtotal_cents DESC LIMIT 1";

/// Where a row of the table is for; `*` is everywhere.
pub struct TablePlace {
    pub country: String,
    pub postcode: String,
}

impl TablePlace {
    pub fn read(country: &str, postcode: &str) -> Result<Self, &'static str> {
        let country = match country.trim() {
            "*" => "*",
            code => super::exchange::country(code).ok_or("unknown country")?,
        };
        let postcode = match postcode.trim().to_uppercase() {
            text if text.is_empty() => "*".to_string(),
            text => text,
        };
        let start = postcode.strip_suffix('*').unwrap_or(&postcode);
        if postcode.len() > 20 || !start.chars().all(|c| c.is_ascii_alphanumeric() || c == ' ' || c == '-') {
            return Err("the postcode must be like 70000 or 70*");
        }
        Ok(Self { country: country.into(), postcode })
    }
}

/// Adds a row, or changes the price of the one for the same place and order
/// value and answers false.
pub async fn save_table_rate(tx: &mut sqlx::Transaction<'_, sqlx::Any>, place: &TablePlace, from: i64, cents: i64) -> ApiResult<bool> {
    let (new,): (i64,) = sqlx::query_as(
        "INSERT INTO shipping_tablerates (country_id, postcode, min_subtotal_cents, price_cents) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (country_id, postcode, min_subtotal_cents) DO UPDATE SET price_cents = excluded.price_cents RETURNING (xmax = 0)::INT::BIGINT",
    )
    .bind(&place.country)
    .bind(&place.postcode)
    .bind(from)
    .bind(cents)
    .fetch_one(&mut **tx)
    .await?;
    Ok(new == 1)
}

/// Rates for goods worth `value` after discount, going to `country`.
pub async fn rates(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    store: &Store,
    items_qty: i64,
    value: i64,
    country: Option<&str>,
    postcode: Option<&str>,
) -> ApiResult<Vec<Rate>> {
    let mut rates = Vec::new();
    for carrier in carriers(store) {
        let cents = match carrier.0 {
            "flatrate" => {
                let each = store.config_cents("carriers/flatrate/price").unwrap_or(FLAT_RATE_CENTS_PER_ITEM);
                Some(currency::round(each, store.base_unit()) * items_qty)
            },
            "freeshipping" => {
                let from = store
                    .config_cents("carriers/freeshipping/free_shipping_subtotal")
                    .unwrap_or_else(|| setting("FREE_SHIPPING_CENTS", 10_000));
                (value >= from).then_some(0)
            },
            _ => sqlx::query_as::<_, (i64,)>(TABLE_RATE)
                .bind(country.unwrap_or("*"))
                .bind(postcode.unwrap_or("*"))
                .bind(value)
                .fetch_optional(&mut **tx)
                .await?
                .map(|(cents,)| currency::round(cents, store.base_unit())),
        };
        rates.extend(cents.map(|cents| Rate { carrier, cents }));
    }
    Ok(rates)
}
