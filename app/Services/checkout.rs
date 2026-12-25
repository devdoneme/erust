//! Quote -> order, the part of Magento_Quote / Magento_Sales that has to be
//! atomic: one cart yields at most one order, and stock never goes negative.
use larust_support::serde_json::{self, json, Value};
use larust_support::orm::{pool, sqlx};

use super::emails::{self, OrderConfirmation};
use super::{stock, tax};
use super::store::{self, Store};
use crate::models::product;
use super::{currency, methods, price_rules, ApiError, ApiResult};

#[derive(sqlx::FromRow)]
pub struct Line {
    pub item_id: i64,
    pub product_id: i64,
    pub sku: String,
    pub name: String,
    pub price_cents: i64,
    pub qty: i64,
    pub type_id: String,
    /// 1 when the product is enabled and on the cart's website.
    pub available: i64,
}

/// Prices are those of the customer's group; tier prices also depend on the
/// quantity and never make a line dearer. Bundles use their components' prices.
const LINES: &str = "SELECT w.item_id, w.product_id, w.sku, w.name, w.type_id, w.qty, w.available, \
    CASE WHEN w.type_id = 'bundle' THEN COALESCE((SELECT SUM(c.final_cents * b.qty)::BIGINT \
        FROM bundle_components b JOIN product_prices c ON c.product_id = b.child_id AND c.group_id = w.group_id \
            AND c.website_id = w.website_id \
        WHERE b.bundle_id = w.product_id), 0) \
    ELSE LEAST(f.final_cents, COALESCE((SELECT MIN(CASE t.price_type WHEN 'fixed' THEN t.amount \
            ELSE w.regular - (w.regular * t.amount + 5000) / 10000 END) FROM tier_prices t \
        WHERE t.product_id = w.product_id AND t.group_id IN (-1, w.group_id) AND t.qty <= w.qty), \
        f.final_cents)) END AS price_cents \
    FROM (SELECT i.item_id, i.product_id, p.sku, COALESCE(s.name, p.name) AS name, p.type_id, i.qty, \
            COALESCE(s.price_cents, p.price_cents) AS regular, (COALESCE(s.status, 0) = 1)::INT AS available, \
            COALESCE(u.group_id, 0) AS group_id, q.website_id \
        FROM quote_items i JOIN products p ON p.id = i.product_id JOIN quotes q ON q.id = i.quote_id \
        LEFT JOIN store_products s ON s.id = p.id AND s.store_id = q.store_id \
        LEFT JOIN customers u ON u.id = q.customer_id WHERE i.quote_id = $1) w \
    JOIN product_prices f ON f.product_id = w.product_id AND f.group_id = w.group_id AND f.website_id = w.website_id \
    ORDER BY w.item_id";

#[derive(Clone)]
pub struct Totals {
    pub items_qty: i64,
    pub subtotal: i64,
    pub shipping: i64,
    /// All discounts, including `manual`.
    pub discount: i64,
    /// What a cashier took off by hand.
    pub manual: i64,
    pub tax: i64,
    pub grand_total: i64,
}

pub fn totals(lines: &[Line], discount: i64, tax: i64, shipping: i64) -> Totals {
    let items_qty = lines.iter().map(|l| l.qty).sum();
    let subtotal = lines.iter().map(|l| l.price_cents * l.qty).sum::<i64>();
    let grand_total = subtotal - discount + tax + shipping;
    let mut totals = Totals { items_qty, subtotal, shipping, discount, manual: 0, tax, grand_total };
    for module in crate::modules::enabled() {
        module.collect_totals(&mut totals);
    }
    totals
}

/// Nothing to ship: no shipping method is needed. An empty cart is not virtual.
pub fn is_virtual(lines: &[Line]) -> bool {
    !lines.is_empty() && physical_qty(lines) == 0
}

fn physical_qty(lines: &[Line]) -> i64 {
    lines.iter().filter(|l| !product::is_virtual(&l.type_id)).map(|l| l.qty).sum()
}

pub fn check_line(sku: &str, qty: i64) -> ApiResult<()> {
    crate::modules::enabled()
        .try_for_each(|m| m.check_line(sku, qty))
        .map_err(ApiError::bad_request)
}

/// The same totals in the shopper's currency. As in Magento each unit price is
/// converted and rounded first, so the shown lines add up to the shown total.
fn converted(lines: &[Line], base: &Totals, store: &Store) -> Totals {
    if store.currency == store.base {
        return base.clone();
    }
    let subtotal = lines.iter().map(|l| store.convert(l.price_cents) * l.qty).sum::<i64>();
    // A cart discounted to nothing stays free in every currency.
    let discount = if base.discount == base.subtotal {
        subtotal
    } else {
        store.convert(base.discount).min(subtotal)
    };
    let (shipping, tax) = (store.convert(base.shipping), store.convert(base.tax));
    Totals {
        items_qty: base.items_qty,
        subtotal,
        shipping,
        discount,
        manual: store.convert(base.manual),
        tax,
        grand_total: subtotal - discount + tax + shipping,
    }
}

pub async fn lines(quote_id: &str) -> ApiResult<Vec<Line>> {
    let store = store::current().await?;
    Ok(rounded(&store, sqlx::query_as(LINES).bind(quote_id).fetch_all(pool()?).await?))
}

/// The same inside a transaction. Functions with a `tx` take the store as an
/// argument: looking it up there could wait forever for a second connection.
pub async fn lines_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    store: &Store,
    quote_id: &str,
) -> ApiResult<Vec<Line>> {
    Ok(rounded(store, sqlx::query_as(LINES).bind(quote_id).fetch_all(&mut **tx).await?))
}

/// Prices as whole units of the base currency (a tier may be 7.5% off ¥99).
fn rounded(store: &Store, mut lines: Vec<Line>) -> Vec<Line> {
    let unit = store.base_unit();
    for line in &mut lines {
        line.price_cents = currency::round(line.price_cents, unit);
    }
    lines
}

/// Everything a cart costs, computed the same way for display and ordering.
struct Priced {
    /// In the base currency.
    totals: Totals,
    /// In the shopper's currency.
    shown: Totals,
    discount: price_rules::Discount,
    /// The chosen shipping method can be used for this cart.
    shippable: bool,
}

async fn price(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    store: &Store,
    quote_id: &str,
    lines: &[Line],
) -> ApiResult<Priced> {
    let mut discount = price_rules::cart_discount(tx, store, quote_id, lines).await?;
    let left = lines.iter().map(|l| l.price_cents * l.qty).sum::<i64>() - discount.cents;
    let manual = manual_discount(tx, store, quote_id, left).await?;
    discount.cents += manual;
    let (method, country, region, postcode): (String, String, String, String) = sqlx::query_as(
        "SELECT shipping_method, COALESCE(a ->> 'country_id', ''), COALESCE(a ->> 'region_code', ''), COALESCE(a ->> 'postcode', '') \
         FROM (SELECT shipping_method, shipping_address::JSONB AS a FROM quotes WHERE id = $1) q",
    )
    .bind(quote_id)
    .fetch_one(&mut **tx)
    .await?;
    let tax_rate = tax::rate(tx, &country, &region, &postcode).await?;
    let rate = shipping_rates(tx, store, quote_id, lines, discount.cents, None)
        .await?
        .into_iter()
        .find(|r| r.code() == method);
    // As in Magento, a method that is not available adds nothing to the
    // totals; ordering is refused until another one is chosen.
    let shipping = rate.as_ref().map_or(0, |r| r.cents);
    // Magento's default: tax the discounted goods, not the shipping.
    let goods = lines.iter().map(|l| l.price_cents * l.qty).sum::<i64>() - discount.cents;
    let tax = currency::ratio(goods, tax_rate, tax::ONE, store.base_unit());
    let mut totals = totals(lines, discount.cents, tax, shipping);
    totals.manual = manual;
    let shown = converted(lines, &totals, store);
    Ok(Priced { totals, shown, discount, shippable: rate.is_some() || method == IN_STORE || is_virtual(lines) })
}

/// The cashier's discount on goods worth `left`, in the base currency.
async fn manual_discount(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    store: &Store,
    quote_id: &str,
    left: i64,
) -> ApiResult<i64> {
    let (kind, amount): (Option<String>, i64) =
        sqlx::query_as("SELECT manual_discount_kind, manual_discount_amount FROM quotes WHERE id = $1")
            .bind(quote_id)
            .fetch_one(&mut **tx)
            .await?;
    Ok(match kind.as_deref() {
        Some("percent") => currency::ratio(left, amount, 10_000, store.base_unit()),
        // More than the goods cost, in what the shopper sees, makes them free.
        Some(_) if amount >= store.convert(left) => left,
        Some(_) => currency::round(store.to_base(amount), store.base_unit()).min(left),
        None => 0,
    })
}

async fn shipping_rates(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    store: &Store,
    quote_id: &str,
    lines: &[Line],
    discount: i64,
    destination: Option<(String, String)>,
) -> ApiResult<Vec<methods::Rate>> {
    let (country, postcode) = match destination {
        Some((country, postcode)) => (Some(country), Some(postcode)),
        None => sqlx::query_as(
            "SELECT shipping_address::JSONB ->> 'country_id', \
             shipping_address::JSONB ->> 'postcode' FROM quotes WHERE id = $1",
        )
        .bind(quote_id)
        .fetch_one(&mut **tx)
        .await?,
    };
    if is_virtual(lines) {
        return Ok(Vec::new());
    }
    let items_qty = physical_qty(lines);
    let value = lines.iter().map(|l| l.price_cents * l.qty).sum::<i64>() - discount;
    methods::rates(tx, store, items_qty, value, country.as_deref(), postcode.as_deref()).await
}

/// Shipping methods for the cart's address, or for a (country, postcode).
pub async fn estimate(quote_id: &str, destination: Option<(String, String)>) -> ApiResult<Vec<methods::Rate>> {
    let store = store::current().await?;
    let mut tx = pool()?.begin().await?;
    let lines = lines_in(&mut tx, &store, quote_id).await?;
    let discount = price_rules::cart_discount(&mut tx, &store, quote_id, &lines).await?;
    shipping_rates(&mut tx, &store, quote_id, &lines, discount.cents, destination).await
}

/// (base currency, shopper's currency)
pub async fn cart_totals(quote_id: &str) -> ApiResult<(Totals, Totals)> {
    let store = store::current().await?;
    let mut tx = pool()?.begin().await?;
    let lines = lines_in(&mut tx, &store, quote_id).await?;
    let priced = price(&mut tx, &store, quote_id, &lines).await?;
    Ok((priced.totals, priced.shown))
}

/// The quote's shipping method when the goods are handed over in a shop, and
/// the payment method then. Neither can be chosen in a web cart.
pub const IN_STORE: &str = "pos_instore";
pub const POS_PAYMENT: &str = "pos";

/// The country of an address as stored.
pub fn country_of(address: &str) -> Option<String> {
    serde_json::from_str::<Value>(address).ok()?["country_id"].as_str().map(str::to_string)
}

/// What an order says about its payment.
pub fn read_info(stored: &str) -> Value {
    serde_json::from_str(stored).unwrap_or_default()
}

pub struct Payment {
    pub method: String,
    pub po_number: Option<String>,
}

pub async fn place_order(quote_id: &str, payment: &Payment) -> ApiResult<i64> {
    let store = store::current().await?;
    // Dropping the transaction on any early return rolls everything back.
    let mut tx = pool()?.begin().await?;

    // Claims the cart; a second order of the same cart waits here.
    let claimed = sqlx::query("UPDATE quotes SET is_active = 0 WHERE id = $1 AND is_active = 1")
        .bind(quote_id)
        .execute(&mut *tx)
        .await?;
    if claimed.rows_affected() == 0 {
        return Err(ApiError::not_found("No such active cart."));
    }
    let (order_id, _) = place_in(&mut tx, &store, quote_id, payment).await?;
    tx.commit().await?;
    placed(order_id).await;
    Ok(order_id)
}

/// Turns a quote into an order inside the caller's transaction, which must
/// already hold the write lock and own the quote. Returns the order id and the
/// totals in the shopper's currency. After committing, call `placed`.
pub async fn place_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    store: &Store,
    quote_id: &str,
    payment: &Payment,
) -> ApiResult<(i64, Totals)> {
    let (email, address): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT email, shipping_address FROM quotes WHERE id = $1")
            .bind(quote_id)
            .fetch_one(&mut **tx)
            .await?;
    let (Some(email), Some(address)) = (email, address) else {
        return Err(ApiError::bad_request("The shipping address is missing."));
    };

    let lines = lines_in(tx, store, quote_id).await?;
    if lines.is_empty() {
        return Err(ApiError::bad_request("The cart is empty."));
    }

    for line in &lines {
        if line.available != 1 {
            return Err(ApiError::bad_request(format!("Product {} is not available.", line.sku)));
        }
        check_line(&line.sku, line.qty)?;
    }

    let (location,): (i64,) = sqlx::query_as("SELECT stock_location_id FROM quotes WHERE id = $1")
        .bind(quote_id)
        .fetch_one(&mut **tx)
        .await?;

    // (cart line, product, quantity) taken on behalf of bundle lines.
    let mut components = Vec::new();
    // The same for everything that is taken, with the line's SKU for messages.
    let mut wanted = Vec::new();
    for line in &lines {
        if line.type_id != "bundle" {
            wanted.push((line.product_id, line.qty, line));
            continue;
        }
        let parts: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT child_id, qty FROM bundle_components WHERE bundle_id = $1",
        )
        .bind(line.product_id)
        .fetch_all(&mut **tx)
        .await?;
        if parts.is_empty() {
            return Err(ApiError::bad_request(format!("Product {} is not available.", line.sku)));
        }
        for (child_id, per_bundle) in parts {
            check_enabled(tx, child_id, &line.sku).await?;
            wanted.push((child_id, per_bundle * line.qty, line));
            components.push((line.item_id, child_id, per_bundle * line.qty));
        }
    }
    wanted.sort_by_key(|w| w.0);
    // What the cart held is taken for the order; nobody else can come between.
    stock::release_cart(tx, quote_id, &wanted.iter().map(|w| w.0).collect::<Vec<_>>()).await?;
    let in_store = payment.method == POS_PAYMENT;
    // (cart line, product, quantity) that leaves later, when it is shipped.
    let mut committed = Vec::new();
    for (product_id, qty, line) in wanted {
        let taken = if product::is_virtual(&line.type_id) {
            // Shops hold no stock of what cannot be held, and it is not shipped.
            let reason = if in_store { "pos_sale" } else { "order_shipped" };
            stock::take(tx, stock::WEB, product_id, qty, reason, &format!("cart:{quote_id}")).await?
        } else if in_store {
            stock::take(tx, location, product_id, qty, "pos_sale", &format!("cart:{quote_id}")).await?
        } else {
            committed.push((line.item_id, product_id, qty));
            stock::commit(tx, location, product_id, qty).await?
        };
        if !taken {
            return Err(not_enough(&line.sku));
        }
    }

    let Priced { totals, shown, discount, shippable } = price(tx, store, quote_id, &lines).await?;
    let (coupon,): (Option<String>,) = sqlx::query_as("SELECT coupon_code FROM quotes WHERE id = $1")
        .bind(quote_id)
        .fetch_one(&mut **tx)
        .await?;
    // Never charge more than the shopper saw because a coupon ran out meanwhile.
    if coupon.is_some() && !discount.coupon_valid {
        return Err(ApiError::bad_request("The coupon code isn't valid anymore. Remove it to continue."));
    }
    if !shippable {
        return Err(ApiError::bad_request("The shipping method is not available. Choose another one."));
    }
    let info = if in_store {
        json!({})
    } else {
        let country = country_of(&address);
        let offers = methods::payments_for(store, totals.grand_total);
        let offer = offers.into_iter().find(|p| p.code == payment.method && p.is_for(country.as_deref()));
        offer.ok_or_else(|| ApiError::bad_request("The requested payment method is not available."))?.info
    };
    let po_number = payment.po_number.as_deref().map(str::trim).filter(|n| !n.is_empty());
    if payment.method == "purchaseorder" && po_number.is_none() {
        return Err(ApiError::bad_request("A purchase order number is required."));
    }
    let (order_id,): (i64,) = sqlx::query_as(
        "INSERT INTO sales_orders (quote_id, status, customer_email, shipping_address, \
         payment_method, subtotal_cents, shipping_cents, grand_total_cents, discount_cents, \
         customer_id, coupon_code, tax_cents, po_number, shipping_method, \
         store_id, base_currency_code, order_currency_code, base_to_order_rate_e12, order_subtotal_cents, \
         order_discount_cents, order_tax_cents, order_shipping_cents, order_grand_total_cents, shipped, stock_location_id, payment_info) \
         SELECT id, 'pending', $1, $2, $3, $4, $5, $6, $7, customer_id, \
         CASE WHEN $8 > 0 THEN coupon_code END, $9, $10, CASE WHEN $11 = 1 THEN '' ELSE shipping_method END, \
         $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, stock_location_id, $22 FROM quotes WHERE id = $23 RETURNING entity_id",
    )
    .bind(email)
    .bind(address)
    .bind(&payment.method)
    .bind(totals.subtotal)
    .bind(totals.shipping)
    .bind(totals.grand_total)
    .bind(totals.discount)
    .bind(totals.discount)
    .bind(totals.tax)
    .bind(po_number)
    .bind(i64::from(is_virtual(&lines)))
    .bind(store.id)
    .bind(&store.base)
    .bind(&store.currency)
    .bind(store.rate_e12)
    .bind(shown.subtotal)
    .bind(shown.discount)
    .bind(shown.tax)
    .bind(shown.shipping)
    .bind(shown.grand_total)
    .bind(i64::from(is_virtual(&lines)))
    .bind(info.to_string())
    .bind(quote_id)
    .fetch_one(&mut **tx)
    .await?;

    let mut order_items = std::collections::HashMap::new();
    for line in &lines {
        let (order_item_id,): (i64,) = sqlx::query_as(
            "INSERT INTO sales_order_items (order_id, sku, name, price_cents, qty_ordered, product_id, \
             order_price_cents, is_virtual) VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING item_id",
        )
        .bind(order_id)
        .bind(&line.sku)
        .bind(&line.name)
        .bind(line.price_cents)
        .bind(line.qty)
        .bind(line.product_id)
        .bind(store.convert(line.price_cents))
        .bind(i64::from(product::is_virtual(&line.type_id)))
        .fetch_one(&mut **tx)
        .await?;
        order_items.insert(line.item_id, order_item_id);
        if line.type_id == "downloadable" {
            let links = sqlx::query(
                "INSERT INTO downloadable_purchases (order_item_id, title, file, url, downloads_bought) \
                 SELECT $1, title, file, url, max_downloads * $2 FROM downloadable_links WHERE product_id = $3 \
                 ORDER BY sort_order, id",
            )
            .bind(order_item_id)
            .bind(line.qty)
            .bind(line.product_id)
            .execute(&mut **tx)
            .await?;
            if links.rows_affected() == 0 {
                return Err(ApiError::bad_request(format!("Product {} is not available.", line.sku)));
            }
        }
    }

    for (line_id, product_id, qty) in committed {
        if let Some(item) = order_items.get(&line_id) {
            stock::record(tx, (order_id, *item), location, product_id, qty).await?;
        }
    }
    for (line_id, product_id, qty) in components {
        sqlx::query("INSERT INTO sales_order_components (order_id, product_id, qty, order_item_id) VALUES ($1, $2, $3, $4)")
            .bind(order_id)
            .bind(product_id)
            .bind(qty)
            .bind(order_items.get(&line_id).copied())
            .execute(&mut **tx)
            .await?;
    }
    price_rules::record_use(tx, order_id, &discount.rule_ids).await?;
    if payment.method == "free" && methods::free_is_invoiced(store) {
        super::fulfilment::invoice_in(tx, order_id, &[]).await?;
    }
    Ok((order_id, shown))
}

/// What follows a committed order: the confirmation mail and the modules.
pub async fn placed(order_id: i64) {
    let found = match pool() {
        Ok(pool) => sqlx::query_as::<_, (String, i64, String, String)>(
            "SELECT customer_email, order_grand_total_cents, order_currency_code, payment_info FROM sales_orders WHERE entity_id = $1",
        )
        .bind(order_id)
        .fetch_one(pool)
        .await
        .ok(),
        Err(_) => None,
    };
    // A sale in a shop may not have an address.
    if let Some((email, total, code, info)) = found.filter(|f| !f.0.is_empty()) {
        emails::send(&email, OrderConfirmation { order_id, grand_total: currency::format(total, &code), payment: read_info(&info) }).await;
    }
    for module in crate::modules::enabled() {
        module.order_placed(order_id);
    }
}

fn not_enough(sku: &str) -> ApiError {
    ApiError::bad_request(format!("Product {sku} is not available in the requested quantity."))
}

/// A line's own status was checked for its store view already, but not that of
/// what is in a bundle.
async fn check_enabled(tx: &mut sqlx::Transaction<'_, sqlx::Any>, product_id: i64, sku: &str) -> ApiResult<()> {
    sqlx::query_as::<_, (i64,)>("SELECT id FROM products WHERE id = $1 AND status = 1")
        .bind(product_id)
        .fetch_optional(&mut **tx)
        .await?
        .map(|_| ())
        .ok_or_else(|| not_enough(sku))
}

/// Holds the cart's goods for 15 minutes, from choosing how to ship.
pub async fn hold(quote_id: &str) -> ApiResult<()> {
    let mut tx = pool()?.begin().await?;
    // Locks the cart first, as ordering does.
    let (active,): (i64,) = sqlx::query_as("SELECT is_active FROM quotes WHERE id = $1 FOR UPDATE")
        .bind(quote_id)
        .fetch_one(&mut *tx)
        .await?;
    if active != 1 {
        return Err(ApiError::not_found("No such active cart."));
    }
    // Virtual goods are not held: ordering takes them at once.
    let wanted: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT i.product_id, i.qty FROM quote_items i JOIN products p ON p.id = i.product_id \
         WHERE i.quote_id = $1 AND p.type_id = 'simple' \
         UNION ALL SELECT b.child_id, b.qty * i.qty FROM quote_items i JOIN bundle_components b ON b.bundle_id = i.product_id \
         WHERE i.quote_id = $1",
    )
    .bind(quote_id)
    .fetch_all(&mut *tx)
    .await?;
    if let Some(missing) = stock::hold_cart(&mut tx, quote_id, &wanted).await? {
        let (sku,): (String,) =
            sqlx::query_as("SELECT sku FROM products WHERE id = $1").bind(missing).fetch_one(&mut *tx).await?;
        return Err(not_enough(&sku));
    }
    tx.commit().await?;
    Ok(())
}

/// Before a cart changes: its own hold must not stand in its way. Goods are
/// held again at the next checkout step.
pub async fn unhold(quote_id: &str) -> ApiResult<()> {
    let mut tx = pool()?.begin().await?;
    stock::release_cart(&mut tx, quote_id, &[]).await?;
    tx.commit().await?;
    Ok(())
}
