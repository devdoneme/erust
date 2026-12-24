//! Quote -> order, the part of Magento_Quote / Magento_Sales that has to be
//! atomic: one cart yields at most one order, and stock never goes negative.
use larust_support::orm::{pool, sqlx};

use super::emails::{self, OrderConfirmation};
use super::store::{self, Store};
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
    CASE WHEN w.type_id = 'bundle' THEN COALESCE((SELECT SUM(c.final_cents * b.qty) \
        FROM bundle_components b JOIN product_prices c ON c.product_id = b.child_id AND c.group_id = w.group_id \
            AND c.website_id = w.website_id \
        WHERE b.bundle_id = w.product_id), 0) \
    ELSE MIN(f.final_cents, COALESCE((SELECT MIN(CASE t.price_type WHEN 'fixed' THEN t.amount \
            ELSE w.regular - (w.regular * t.amount + 5000) / 10000 END) FROM tier_prices t \
        WHERE t.product_id = w.product_id AND t.group_id IN (-1, w.group_id) AND t.qty <= w.qty), \
        f.final_cents)) END AS price_cents \
    FROM (SELECT i.item_id, i.product_id, p.sku, COALESCE(s.name, p.name) AS name, p.type_id, i.qty, \
            COALESCE(s.price_cents, p.price_cents) AS regular, COALESCE(s.status, 0) = 1 AS available, \
            COALESCE(u.group_id, 0) AS group_id, q.website_id \
        FROM quote_items i JOIN products p ON p.id = i.product_id JOIN quotes q ON q.id = i.quote_id \
        LEFT JOIN store_products s ON s.id = p.id AND s.store_id = q.store_id \
        LEFT JOIN customers u ON u.id = q.customer_id WHERE i.quote_id = ?) w \
    JOIN product_prices f ON f.product_id = w.product_id AND f.group_id = w.group_id AND f.website_id = w.website_id \
    ORDER BY w.item_id";

/// Tax rate for the cart's shipping country, 0 when unknown.
const TAX_RATE: &str = "SELECT COALESCE((SELECT t.rate_bp FROM quotes q JOIN tax_rates t \
    ON t.country_id = json_extract(q.shipping_address, '$.country_id') WHERE q.id = ?), 0)";

#[derive(Clone)]
pub struct Totals {
    pub items_qty: i64,
    pub subtotal: i64,
    pub shipping: i64,
    pub discount: i64,
    pub tax: i64,
    pub grand_total: i64,
}

pub fn totals(lines: &[Line], discount: i64, tax: i64, shipping: i64) -> Totals {
    let items_qty = lines.iter().map(|l| l.qty).sum();
    let subtotal = lines.iter().map(|l| l.price_cents * l.qty).sum::<i64>();
    let grand_total = subtotal - discount + tax + shipping;
    let mut totals = Totals { items_qty, subtotal, shipping, discount, tax, grand_total };
    for module in crate::modules::enabled() {
        module.collect_totals(&mut totals);
    }
    totals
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
    let discount = price_rules::cart_discount(tx, store, quote_id, lines).await?;
    let (tax_rate,): (i64,) = sqlx::query_as(TAX_RATE).bind(quote_id).fetch_one(&mut **tx).await?;
    let (method,): (String,) = sqlx::query_as("SELECT shipping_method FROM quotes WHERE id = ?")
        .bind(quote_id)
        .fetch_one(&mut **tx)
        .await?;
    let rate = shipping_rates(tx, store, quote_id, lines, discount.cents, None)
        .await?
        .into_iter()
        .find(|r| r.code() == method);
    // As in Magento, a method that is not available adds nothing to the
    // totals; ordering is refused until another one is chosen.
    let shipping = rate.as_ref().map_or(0, |r| r.cents);
    // Magento's default: tax the discounted goods, not the shipping.
    let goods = lines.iter().map(|l| l.price_cents * l.qty).sum::<i64>() - discount.cents;
    let tax = currency::ratio(goods, tax_rate, 10_000, store.base_unit());
    let totals = totals(lines, discount.cents, tax, shipping);
    let shown = converted(lines, &totals, store);
    Ok(Priced { totals, shown, discount, shippable: rate.is_some() })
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
            "SELECT json_extract(shipping_address, '$.country_id'), \
             json_extract(shipping_address, '$.postcode') FROM quotes WHERE id = ?",
        )
        .bind(quote_id)
        .fetch_one(&mut **tx)
        .await?,
    };
    let items_qty = lines.iter().map(|l| l.qty).sum();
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

pub struct Payment {
    pub method: String,
    pub po_number: Option<String>,
}

pub async fn place_order(quote_id: &str, payment: &Payment) -> ApiResult<i64> {
    let store = store::current().await?;
    // Dropping the transaction on any early return rolls everything back.
    let mut tx = pool()?.begin().await?;

    // Writing first takes SQLite's write lock and claims the cart.
    let claimed = sqlx::query("UPDATE quotes SET is_active = 0 WHERE id = ? AND is_active = 1")
        .bind(quote_id)
        .execute(&mut *tx)
        .await?;
    if claimed.rows_affected() == 0 {
        return Err(ApiError::not_found("No such active cart."));
    }

    let (email, address): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT email, shipping_address FROM quotes WHERE id = ?")
            .bind(quote_id)
            .fetch_one(&mut *tx)
            .await?;
    let (Some(email), Some(address)) = (email, address) else {
        return Err(ApiError::bad_request("The shipping address is missing."));
    };

    let lines = lines_in(&mut tx, &store, quote_id).await?;
    if lines.is_empty() {
        return Err(ApiError::bad_request("The cart is empty."));
    }

    for line in &lines {
        if line.available != 1 {
            return Err(ApiError::bad_request(format!("Product {} is not available.", line.sku)));
        }
        check_line(&line.sku, line.qty)?;
    }

    // (cart line, product, quantity) taken on behalf of bundle lines.
    let mut components = Vec::new();
    for line in &lines {
        if line.type_id != "bundle" {
            take_stock(&mut tx, line.product_id, line.qty, &line.sku, false).await?;
            continue;
        }
        let parts: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT child_id, qty FROM bundle_components WHERE bundle_id = ?",
        )
        .bind(line.product_id)
        .fetch_all(&mut *tx)
        .await?;
        if parts.is_empty() {
            return Err(ApiError::bad_request(format!("Product {} is not available.", line.sku)));
        }
        for (child_id, per_bundle) in parts {
            take_stock(&mut tx, child_id, per_bundle * line.qty, &line.sku, true).await?;
            components.push((line.item_id, child_id, per_bundle * line.qty));
        }
    }

    let Priced { totals, shown, discount, shippable } = price(&mut tx, &store, quote_id, &lines).await?;
    let (coupon,): (Option<String>,) = sqlx::query_as("SELECT coupon_code FROM quotes WHERE id = ?")
        .bind(quote_id)
        .fetch_one(&mut *tx)
        .await?;
    // Never charge more than the shopper saw because a coupon ran out meanwhile.
    if coupon.is_some() && !discount.coupon_valid {
        return Err(ApiError::bad_request("The coupon code isn't valid anymore. Remove it to continue."));
    }
    if !shippable {
        return Err(ApiError::bad_request("The shipping method is not available. Choose another one."));
    }
    if !methods::payments_for(&store, totals.grand_total).iter().any(|(code, _)| *code == payment.method) {
        return Err(ApiError::bad_request("The requested payment method is not available."));
    }
    let po_number = payment.po_number.as_deref().map(str::trim).filter(|n| !n.is_empty());
    if payment.method == "purchaseorder" && po_number.is_none() {
        return Err(ApiError::bad_request("A purchase order number is required."));
    }
    let (order_id,): (i64,) = sqlx::query_as(
        "INSERT INTO sales_orders (quote_id, status, customer_email, shipping_address, \
         payment_method, subtotal_cents, shipping_cents, grand_total_cents, discount_cents, \
         customer_id, coupon_code, tax_cents, po_number, shipping_method, \
         store_id, base_currency_code, order_currency_code, base_to_order_rate_e12, order_subtotal_cents, \
         order_discount_cents, order_tax_cents, order_shipping_cents, order_grand_total_cents) \
         SELECT id, 'pending', ?, ?, ?, ?, ?, ?, ?, customer_id, \
         CASE WHEN ? > 0 THEN coupon_code END, ?, ?, shipping_method, \
         ?, ?, ?, ?, ?, ?, ?, ?, ? FROM quotes WHERE id = ? RETURNING entity_id",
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
    .bind(store.id)
    .bind(&store.base)
    .bind(&store.currency)
    .bind(store.rate_e12)
    .bind(shown.subtotal)
    .bind(shown.discount)
    .bind(shown.tax)
    .bind(shown.shipping)
    .bind(shown.grand_total)
    .bind(quote_id)
    .fetch_one(&mut *tx)
    .await?;

    let mut order_items = std::collections::HashMap::new();
    for line in &lines {
        let (order_item_id,): (i64,) = sqlx::query_as(
            "INSERT INTO sales_order_items (order_id, sku, name, price_cents, qty_ordered, product_id, \
             order_price_cents) VALUES (?, ?, ?, ?, ?, ?, ?) RETURNING item_id",
        )
        .bind(order_id)
        .bind(&line.sku)
        .bind(&line.name)
        .bind(line.price_cents)
        .bind(line.qty)
        .bind(line.product_id)
        .bind(store.convert(line.price_cents))
        .fetch_one(&mut *tx)
        .await?;
        order_items.insert(line.item_id, order_item_id);
    }

    for (line_id, product_id, qty) in components {
        sqlx::query("INSERT INTO sales_order_components (order_id, product_id, qty, order_item_id) VALUES (?, ?, ?, ?)")
            .bind(order_id)
            .bind(product_id)
            .bind(qty)
            .bind(order_items.get(&line_id).copied())
            .execute(&mut *tx)
            .await?;
    }
    price_rules::record_use(&mut tx, order_id, &discount.rule_ids).await?;

    tx.commit().await?;
    if let Ok((email,)) = sqlx::query_as::<_, (String,)>(
        "SELECT customer_email FROM sales_orders WHERE entity_id = ?",
    )
    .bind(order_id)
    .fetch_one(pool()?)
    .await
    {
        let message = OrderConfirmation { order_id, grand_total: store.format(shown.grand_total) };
        emails::send(&email, message).await;
    }
    for module in crate::modules::enabled() {
        module.order_placed(order_id);
    }
    Ok(order_id)
}

async fn take_stock(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    product_id: i64,
    qty: i64,
    sku: &str,
    // A line's own status was checked for its store view already.
    check_status: bool,
) -> ApiResult<()> {
    let taken =
        sqlx::query("UPDATE products SET qty = qty - ? WHERE id = ? AND (? = 0 OR status = 1) AND qty >= ?")
            .bind(qty)
            .bind(product_id)
            .bind(i64::from(check_status))
            .bind(qty)
            .execute(&mut **tx)
            .await?;
    if taken.rows_affected() == 0 {
        return Err(ApiError::bad_request(format!(
            "Product {sku} is not available in the requested quantity."
        )));
    }
    Ok(())
}
