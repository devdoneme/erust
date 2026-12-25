//! Invoices, shipments and credit memos for all or part of an order.
//! Every operation is one transaction that starts by writing to the order, so
//! two requests cannot both fulfil the same units.
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use serde::Deserialize;

use super::{currency, stock, ApiError, ApiResult};
use crate::models::product::money;

type Tx<'a> = sqlx::Transaction<'a, sqlx::Any>;

#[derive(Clone, Debug, Deserialize)]
pub struct ItemQty {
    pub order_item_id: i64,
    pub qty: i64,
}

#[derive(sqlx::FromRow)]
struct Item {
    item_id: i64,
    product_id: Option<i64>,
    price_cents: i64,
    order_price_cents: i64,
    qty_ordered: i64,
    qty_invoiced: i64,
    qty_shipped: i64,
    qty_refunded: i64,
    qty_canceled: i64,
    is_virtual: i64,
}

impl Item {
    fn to_invoice(&self) -> i64 {
        self.qty_ordered - self.qty_invoiced - self.qty_canceled
    }
    /// Refunded units are taken from the unshipped ones first.
    fn to_ship(&self) -> i64 {
        if self.is_virtual == 1 {
            return 0;
        }
        (self.qty_ordered - self.qty_shipped - self.qty_refunded - self.qty_canceled).max(0)
    }
    fn to_refund(&self) -> i64 {
        self.qty_invoiced - self.qty_refunded
    }
}

/// Explains why a guarded lifecycle UPDATE matched nothing.
pub async fn refused(id: i64, action: &str) -> ApiResult<ApiError> {
    let found: Option<(String,)> = sqlx::query_as("SELECT status FROM sales_orders WHERE entity_id = $1")
        .bind(id)
        .fetch_optional(pool()?)
        .await?;
    Ok(match found {
        Some((status,)) => ApiError::bad_request(format!("Cannot {action} an order in status {status}.")),
        None => ApiError::not_found("The entity that was requested doesn't exist."),
    })
}

/// Takes the write lock on an open order.
async fn open(order_id: i64, action: &str) -> ApiResult<Tx<'static>> {
    let mut tx = pool()?.begin().await?;
    let locked = sqlx::query(
        "UPDATE sales_orders SET status = status \
         WHERE entity_id = $1 AND status NOT IN ('canceled', 'closed', 'holded')",
    )
    .bind(order_id)
    .execute(&mut *tx)
    .await?;
    if locked.rows_affected() == 0 {
        drop(tx);
        return Err(refused(order_id, action).await?);
    }
    Ok(tx)
}

async fn items(tx: &mut Tx<'_>, order_id: i64) -> ApiResult<Vec<Item>> {
    Ok(sqlx::query_as(
        "SELECT item_id, product_id, price_cents, order_price_cents, qty_ordered, qty_invoiced, qty_shipped, \
         qty_refunded, qty_canceled, is_virtual FROM sales_order_items WHERE order_id = $1 ORDER BY item_id",
    )
    .bind(order_id)
    .fetch_all(&mut **tx)
    .await?)
}

/// The units to handle: what was asked for, or everything `available`.
fn choose(
    items: &[Item],
    wanted: &[ItemQty],
    available: fn(&Item) -> i64,
    action: &str,
) -> ApiResult<Vec<ItemQty>> {
    if wanted.is_empty() {
        let all: Vec<ItemQty> = items
            .iter()
            .filter(|i| available(i) > 0)
            .map(|i| ItemQty { order_item_id: i.item_id, qty: available(i) })
            .collect();
        if all.is_empty() {
            return Err(ApiError::bad_request(format!("The order has no items left to {action}.")));
        }
        return Ok(all);
    }
    for (n, want) in wanted.iter().enumerate() {
        let item = items
            .iter()
            .find(|i| i.item_id == want.order_item_id)
            .ok_or_else(|| ApiError::bad_request(format!("Item {} is not in this order.", want.order_item_id)))?;
        if wanted[..n].iter().any(|w| w.order_item_id == want.order_item_id) {
            return Err(ApiError::bad_request(format!("Item {} is listed twice.", want.order_item_id)));
        }
        if !(1..=available(item)).contains(&want.qty) {
            return Err(ApiError::bad_request(format!(
                "Item {} has {} left to {action}.",
                want.order_item_id,
                available(item)
            )));
        }
    }
    Ok(wanted.to_vec())
}

/// Goods in (base currency, order currency).
type Pair = (i64, i64);

fn value(items: &[Item], units: impl Fn(&Item) -> i64) -> Pair {
    let sum = |price: fn(&Item) -> i64| items.iter().map(|i| price(i) * units(i)).sum();
    (sum(|i| i.price_cents), sum(|i| i.order_price_cents))
}

fn chosen_qty(chosen: &[ItemQty], item: &Item) -> i64 {
    chosen.iter().find(|c| c.order_item_id == item.item_id).map_or(0, |c| c.qty)
}

/// The part of an order-level amount for goods from `before` to `after`, in
/// whole `unit`s. Taking differences of running totals makes the parts add up.
pub fn slice(total: i64, before: i64, after: i64, whole: i64, unit: i64) -> i64 {
    let share = |part: i64| match part {
        0 => 0,
        _ if part == whole => total,
        _ => currency::ratio(total, part, whole, unit),
    };
    share(after) - share(before)
}

struct Amounts {
    subtotal: i64,
    discount: i64,
    tax: i64,
    shipping: i64,
    /// Extra money given back less money kept; credit memos only.
    adjustment: i64,
    unit: i64,
}

impl Amounts {
    fn grand_total(&self) -> i64 {
        self.subtotal - self.discount + self.tax + self.shipping + self.adjustment
    }
}

type OrderTotals = (i64, i64, i64, i64, i64, i64, i64, i64, String, String);

/// Goods worth `value`, after goods worth `before` were already handled, in
/// both currencies. Shipping is the whole order's.
async fn amounts(tx: &mut Tx<'_>, order_id: i64, before: Pair, value: Pair) -> ApiResult<(Amounts, Amounts)> {
    let o: OrderTotals = sqlx::query_as(
        "SELECT subtotal_cents, discount_cents, tax_cents, shipping_cents, order_subtotal_cents, \
         order_discount_cents, order_tax_cents, order_shipping_cents, base_currency_code, \
         order_currency_code FROM sales_orders WHERE entity_id = $1",
    )
    .bind(order_id)
    .fetch_one(&mut **tx)
    .await?;
    let part = |whole: i64, discount: i64, tax: i64, shipping: i64, code: &str, before: i64, value: i64| {
        let unit = currency::unit(code);
        Amounts {
            subtotal: value,
            discount: slice(discount, before, before + value, whole, unit),
            tax: slice(tax, before, before + value, whole, unit),
            shipping,
            adjustment: 0,
            unit,
        }
    };
    Ok((part(o.0, o.1, o.2, o.3, &o.8, before.0, value.0), part(o.4, o.5, o.6, o.7, &o.9, before.1, value.1)))
}

async fn save_amounts(
    tx: &mut Tx<'_>,
    insert: &'static str,
    order_id: i64,
    (base, order): &(Amounts, Amounts),
) -> ApiResult<i64> {
    let mut query = sqlx::query_as::<_, (i64,)>(insert).bind(order_id);
    for a in [base, order] {
        query = query.bind(a.subtotal).bind(a.discount).bind(a.tax).bind(a.shipping).bind(a.grand_total());
    }
    Ok(query.fetch_one(&mut **tx).await?.0)
}

async fn save_items(
    tx: &mut Tx<'_>,
    kind: &str,
    document_id: i64,
    chosen: &[ItemQty],
    update: &'static str,
) -> ApiResult<()> {
    for c in chosen {
        sqlx::query("INSERT INTO sales_document_items (kind, document_id, order_item_id, qty) VALUES ($1, $2, $3, $4)")
            .bind(kind)
            .bind(document_id)
            .bind(c.order_item_id)
            .bind(c.qty)
            .execute(&mut **tx)
            .await?;
        sqlx::query(update).bind(c.qty).bind(c.order_item_id).execute(&mut **tx).await?;
    }
    Ok(())
}

/// `invoiced` / `shipped` mean nothing is left to invoice / ship.
async fn update_status(tx: &mut Tx<'_>, order_id: i64) -> ApiResult<()> {
    let all = items(tx, order_id).await?;
    let invoiced = all.iter().all(|i| i.to_invoice() == 0);
    let shipped = all.iter().all(|i| i.to_ship() == 0);
    let refunded = all.iter().all(|i| i.qty_refunded == i.qty_ordered - i.qty_canceled);
    let status = match (refunded, invoiced && shipped) {
        (true, _) => "closed",
        (_, true) => "complete",
        _ => "processing",
    };
    sqlx::query("UPDATE sales_orders SET invoiced = $1, shipped = $2, status = $3 WHERE entity_id = $4")
        .bind(i64::from(invoiced))
        .bind(i64::from(shipped))
        .bind(status)
        .bind(order_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Offline capture. The first invoice carries the shipping amount.
pub async fn invoice(order_id: i64, wanted: &[ItemQty]) -> ApiResult<i64> {
    let mut tx = open(order_id, "invoice").await?;
    let id = invoice_in(&mut tx, order_id, wanted).await?;
    tx.commit().await?;
    Ok(id)
}

/// The `_in` functions work in the caller's transaction, which must hold the
/// write lock and have checked that the order is open.
pub async fn invoice_in(tx: &mut Tx<'_>, order_id: i64, wanted: &[ItemQty]) -> ApiResult<i64> {
    let all = items(tx, order_id).await?;
    let chosen = choose(&all, wanted, Item::to_invoice, "invoice")?;
    let before = value(&all, |i| i.qty_invoiced);
    let mut a = amounts(tx, order_id, before, value(&all, |i| chosen_qty(&chosen, i))).await?;
    if all.iter().any(|i| i.qty_invoiced > 0) {
        a.0.shipping = 0;
        a.1.shipping = 0;
    }
    let id = save_amounts(
        tx,
        "INSERT INTO sales_invoices (order_id, subtotal_cents, discount_cents, tax_cents, \
         shipping_cents, grand_total_cents, order_subtotal_cents, order_discount_cents, order_tax_cents, \
         order_shipping_cents, order_grand_total_cents) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING entity_id",
        order_id,
        &a,
    )
    .await?;
    save_items(tx, "invoice", id, &chosen,
        "UPDATE sales_order_items SET qty_invoiced = qty_invoiced + $1 WHERE item_id = $2").await?;
    update_status(tx, order_id).await?;
    Ok(id)
}

pub async fn ship(order_id: i64, wanted: &[ItemQty], tracks: &Value) -> ApiResult<i64> {
    let mut tx = open(order_id, "ship").await?;
    let id = ship_in(&mut tx, order_id, wanted, tracks).await?;
    tx.commit().await?;
    Ok(id)
}

/// Ships what there is to ship, which may be nothing, over the counter.
pub async fn hand_over(tx: &mut Tx<'_>, order_id: i64) -> ApiResult<()> {
    if items(tx, order_id).await?.iter().any(|i| i.to_ship() > 0) {
        ship_in(tx, order_id, &[], &json!([])).await?;
    }
    Ok(())
}

async fn ship_in(tx: &mut Tx<'_>, order_id: i64, wanted: &[ItemQty], tracks: &Value) -> ApiResult<i64> {
    let all = items(tx, order_id).await?;
    let chosen = choose(&all, wanted, Item::to_ship, "ship")?;
    let (id,): (i64,) =
        sqlx::query_as("INSERT INTO sales_shipments (order_id, tracks) VALUES ($1, $2) RETURNING entity_id")
            .bind(order_id)
            .bind(tracks.to_string())
            .fetch_one(&mut **tx)
            .await?;
    let leaving: Vec<_> = all.iter().map(|i| (i.item_id, chosen_qty(&chosen, i), i.qty_ordered)).collect();
    stock::close(tx, order_id, &leaving, true).await?;
    save_items(tx, "shipment", id, &chosen,
        "UPDATE sales_order_items SET qty_shipped = qty_shipped + $1 WHERE item_id = $2").await?;
    update_status(tx, order_id).await?;
    Ok(id)
}

#[derive(Default)]
pub struct Refund {
    pub items: Vec<ItemQty>,
    /// In the base currency, as in Magento. `None` refunds all the shipping not refunded yet, as Magento does.
    pub shipping_cents: Option<i64>,
    /// Shipped or virtual items that came back. Unshipped units always return to stock.
    pub return_to_stock: Vec<i64>,
    /// Money given back on top of the goods, and money kept, in the base currency.
    pub adjustment_positive: i64,
    pub adjustment_negative: i64,
    /// Where returned goods go; `None` is where they were sold from.
    pub stock_location: Option<i64>,
}

/// Offline credit memo for invoiced units.
pub async fn refund(order_id: i64, wanted: &Refund) -> ApiResult<i64> {
    let mut tx = open(order_id, "refund").await?;
    let id = refund_in(&mut tx, order_id, wanted).await?;
    tx.commit().await?;
    Ok(id)
}

pub async fn refund_in(tx: &mut Tx<'_>, order_id: i64, wanted: &Refund) -> ApiResult<i64> {
    let all = items(tx, order_id).await?;
    let listed: Vec<ItemQty> = wanted.items.iter().filter(|i| i.qty != 0).cloned().collect();
    // Items listed with quantity 0 only: refund an amount, but no goods.
    let chosen = if listed.is_empty() && !wanted.items.is_empty() {
        Vec::new()
    } else {
        choose(&all, &listed, Item::to_refund, "refund")?
    };
    if let Some(id) = wanted.return_to_stock.iter().find(|id| !chosen.iter().any(|c| c.order_item_id == **id)) {
        return Err(ApiError::bad_request(format!("Item {id} is not being refunded.")));
    }
    let before = value(&all, |i| i.qty_refunded);
    let mut a = amounts(tx, order_id, before, value(&all, |i| chosen_qty(&chosen, i))).await?;
    let (refunded,): (i64,) =
        sqlx::query_as("SELECT COALESCE(SUM(shipping_cents)::BIGINT, 0) FROM sales_creditmemos WHERE order_id = $1")
            .bind(order_id)
            .fetch_one(&mut **tx)
            .await?;
    let left = a.0.shipping - refunded;
    let shipping = wanted.shipping_cents.unwrap_or(left);
    if !(0..=left).contains(&shipping) {
        return Err(ApiError::bad_request(format!("At most {:.2} of shipping can be refunded.", money(left))));
    }
    a.1.shipping = slice(a.1.shipping, refunded, refunded + shipping, a.0.shipping, a.1.unit);
    a.0.shipping = shipping;
    let adjustments = adjust(tx, order_id, wanted, &mut a).await?;
    if chosen.is_empty() && a.0.grand_total() == 0 {
        return Err(ApiError::bad_request("There is nothing to refund."));
    }
    let id = save_amounts(
        tx,
        "INSERT INTO sales_creditmemos (order_id, subtotal_cents, discount_cents, tax_cents, \
         shipping_cents, grand_total_cents, order_subtotal_cents, order_discount_cents, order_tax_cents, \
         order_shipping_cents, order_grand_total_cents) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING entity_id",
        order_id,
        &a,
    )
    .await?;
    sqlx::query(
        "UPDATE sales_creditmemos SET adjustment_positive_cents = $1, adjustment_negative_cents = $2, \
         order_adjustment_positive_cents = $3, order_adjustment_negative_cents = $4 WHERE entity_id = $5",
    )
    .bind(adjustments[0])
    .bind(adjustments[1])
    .bind(adjustments[2])
    .bind(adjustments[3])
    .bind(id)
    .execute(&mut **tx)
    .await?;
    let location = match wanted.stock_location {
        Some(location) => location,
        None => sold_from(tx, order_id).await?,
    };
    let unshipped = |i: &Item| chosen_qty(&chosen, i).min(i.to_ship());
    let kept: Vec<_> = all.iter().map(|i| (i.item_id, unshipped(i), i.qty_ordered)).collect();
    let back: Vec<_> = all
        .iter()
        .filter(|i| wanted.return_to_stock.contains(&i.item_id))
        .map(|i| (i, chosen_qty(&chosen, i) - unshipped(i)))
        .collect();
    restock(tx, order_id, &kept, &back, location).await?;
    save_items(tx, "creditmemo", id, &chosen,
        "UPDATE sales_order_items SET qty_refunded = qty_refunded + $1 WHERE item_id = $2").await?;
    update_status(tx, order_id).await?;
    Ok(id)
}

/// Applies the adjustments to both currencies' amounts and returns them as
/// base positive, base negative, order positive, order negative. An order never
/// gets back more than was paid.
async fn adjust(tx: &mut Tx<'_>, order_id: i64, wanted: &Refund, a: &mut (Amounts, Amounts)) -> ApiResult<[i64; 4]> {
    let (positive, negative) = (wanted.adjustment_positive, wanted.adjustment_negative);
    if [positive, negative].iter().any(|v| !(0..=100_000_000_000).contains(v) || v % a.0.unit != 0) {
        return Err(ApiError::bad_request("The adjustments must be valid amounts, not below zero."));
    }
    let (rate, earlier): (i64, i64) = sqlx::query_as(
        "SELECT base_to_order_rate_e12, COALESCE((SELECT SUM(c.adjustment_positive_cents)::BIGINT FROM sales_creditmemos c \
         WHERE c.order_id = sales_orders.entity_id), 0) FROM sales_orders WHERE entity_id = $1",
    )
    .bind(order_id)
    .fetch_one(&mut **tx)
    .await?;
    let shown = |cents: i64, unit: i64| currency::ratio(cents, rate, currency::ONE, unit);
    let (mut order_positive, mut order_negative) = (shown(positive, a.1.unit), shown(negative, a.1.unit));
    a.0.adjustment = positive - negative;
    a.1.adjustment = order_positive - order_negative;
    if a.0.grand_total() < 0 {
        return Err(ApiError::bad_request("The adjustment fee is more than the refund."));
    }
    // Without extra money the parts can never exceed what was invoiced.
    if positive + earlier > 0 {
        let (base_left, order_left): (i64, i64) = sqlx::query_as(
            "SELECT COALESCE((SELECT SUM(grand_total_cents)::BIGINT FROM sales_invoices WHERE order_id = $1), 0) \
                - COALESCE((SELECT SUM(grand_total_cents)::BIGINT FROM sales_creditmemos WHERE order_id = $2), 0), \
             COALESCE((SELECT SUM(order_grand_total_cents)::BIGINT FROM sales_invoices WHERE order_id = $3), 0) \
                - COALESCE((SELECT SUM(order_grand_total_cents)::BIGINT FROM sales_creditmemos WHERE order_id = $4), 0)",
        )
        .bind(order_id)
        .bind(order_id)
        .bind(order_id)
        .bind(order_id)
        .fetch_one(&mut **tx)
        .await?;
        if a.0.grand_total() > base_left {
            return Err(ApiError::bad_request(format!("At most {:.2} can be refunded.", money(base_left))));
        }
        // Rounding between currencies may be off by a little: keep to what was paid.
        let over = (a.1.grand_total() - order_left).max(0);
        if over <= order_positive {
            order_positive -= over;
        } else {
            order_negative += over;
        }
        a.1.adjustment = order_positive - order_negative;
    }
    if a.1.grand_total() < 0 {
        order_negative += a.1.grand_total();
        a.1.adjustment = order_positive - order_negative;
    }
    Ok([positive, negative, order_positive, order_negative])
}

/// Only untouched orders; returns the stock and the coupon uses.
pub async fn cancel(order_id: i64) -> ApiResult<()> {
    let mut tx = pool()?.begin().await?;
    let done = sqlx::query("UPDATE sales_orders SET status = 'canceled' WHERE entity_id = $1 AND status = 'pending'")
        .bind(order_id)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        drop(tx);
        return Err(refused(order_id, "cancel").await?);
    }
    let location = sold_from(&mut tx, order_id).await?;
    let all = items(&mut tx, order_id).await?;
    let kept: Vec<_> = all.iter().map(|i| (i.item_id, i.to_ship(), i.qty_ordered)).collect();
    // Virtual goods were not waiting to be shipped.
    let back: Vec<_> = all.iter().map(|i| (i, i.qty_ordered - i.to_ship())).collect();
    restock(&mut tx, order_id, &kept, &back, location).await?;
    sqlx::query("UPDATE sales_order_items SET qty_canceled = qty_ordered WHERE order_id = $1")
        .bind(order_id)
        .execute(&mut *tx)
        .await?;
    super::price_rules::release_use(&mut tx, order_id).await?;
    tx.commit().await?;
    Ok(())
}

async fn sold_from(tx: &mut Tx<'_>, order_id: i64) -> ApiResult<i64> {
    Ok(sqlx::query_as::<_, (i64,)>("SELECT stock_location_id FROM sales_orders WHERE entity_id = $1")
        .bind(order_id)
        .fetch_one(&mut **tx)
        .await?
        .0)
}

/// `kept` is (item, units, units ordered) that never left; `back` came back and
/// is put into `location`. A bundle holds no stock itself: its components go
/// back instead.
async fn restock(
    tx: &mut Tx<'_>, order_id: i64, kept: &[(i64, i64, i64)], back: &[(&Item, i64)], location: i64,
) -> ApiResult<()> {
    let mut returned = Vec::new();
    for (item, units) in back.iter().filter(|(_, units)| *units > 0) {
        let own: Option<(i64,)> = sqlx::query_as("SELECT id FROM products WHERE id = $1 AND type_id <> 'bundle'")
            .bind(item.product_id)
            .fetch_optional(&mut **tx)
            .await?;
        if let Some((product,)) = own {
            returned.push((product, if item.is_virtual == 1 { stock::WEB } else { location }, *units));
        }
        let components: Vec<(i64, i64)> =
            sqlx::query_as("SELECT product_id, qty FROM sales_order_components WHERE order_item_id = $1")
                .bind(item.item_id)
                .fetch_all(&mut **tx)
                .await?;
        returned.extend(components.into_iter().map(|(id, taken)| (id, location, taken * units / item.qty_ordered)));
    }
    returned.sort_unstable();
    let mut all: Vec<i64> = returned.iter().map(|r| r.0).collect();
    for (item, units, _) in kept {
        if *units > 0 {
            let rows: Vec<(i64,)> = sqlx::query_as("SELECT variant_id FROM inventory_reservations WHERE order_item_id = $1")
                .bind(item)
                .fetch_all(&mut **tx)
                .await?;
            all.extend(rows.into_iter().map(|r| r.0));
        }
    }
    stock::lock(tx, &all).await?;
    stock::close(tx, order_id, kept, false).await?;
    for (product, to, units) in returned {
        stock::add(tx, to, product, units, "return", &format!("order:{order_id}")).await?;
    }
    Ok(())
}

async fn document_items(kind: &str, id: i64) -> ApiResult<Vec<Value>> {
    let rows: Vec<(i64, String, String, i64, i64)> = sqlx::query_as(
        "SELECT d.order_item_id, i.sku, i.name, i.order_price_cents, d.qty FROM sales_document_items d \
         JOIN sales_order_items i ON i.item_id = d.order_item_id \
         WHERE d.kind = $1 AND d.document_id = $2 ORDER BY d.order_item_id",
    )
    .bind(kind)
    .bind(id)
    .fetch_all(pool()?)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(item, sku, name, price, qty)| {
            json!({ "order_item_id": item, "sku": sku, "name": name, "price": money(price), "qty": qty })
        })
        .collect())
}

fn missing() -> ApiError {
    ApiError::not_found("The entity that was requested doesn't exist.")
}

#[derive(sqlx::FromRow)]
struct Document {
    order_id: i64,
    created_at: i64,
    subtotal_cents: i64,
    discount_cents: i64,
    tax_cents: i64,
    shipping_cents: i64,
    grand_total_cents: i64,
    order_subtotal_cents: i64,
    order_discount_cents: i64,
    order_tax_cents: i64,
    order_shipping_cents: i64,
    order_grand_total_cents: i64,
    store_id: i64,
    base_currency_code: String,
    order_currency_code: String,
    // Credit memos only.
    #[sqlx(default)]
    adjustment_positive_cents: i64,
    #[sqlx(default)]
    adjustment_negative_cents: i64,
    #[sqlx(default)]
    order_adjustment_positive_cents: i64,
    #[sqlx(default)]
    order_adjustment_negative_cents: i64,
}

macro_rules! document {
    ($table:literal) => {
        concat!(
            "SELECT d.*, o.store_id, o.base_currency_code, o.order_currency_code FROM ", $table,
            " d JOIN sales_orders o ON o.entity_id = d.order_id WHERE d.entity_id = $1"
        )
    };
}

/// An invoice or a credit memo.
pub async fn money_document(kind: &'static str, id: i64) -> ApiResult<Value> {
    let query = if kind == "invoice" { document!("sales_invoices") } else { document!("sales_creditmemos") };
    let d: Document = sqlx::query_as(query).bind(id).fetch_optional(pool()?).await?.ok_or_else(missing)?;
    let mut found = json!({
        "entity_id": id,
        "order_id": d.order_id,
        "store_id": d.store_id,
        "created_at": d.created_at,
        "order_currency_code": d.order_currency_code,
        "subtotal": money(d.order_subtotal_cents),
        "discount_amount": money(-d.order_discount_cents),
        "tax_amount": money(d.order_tax_cents),
        "shipping_amount": money(d.order_shipping_cents),
        "grand_total": money(d.order_grand_total_cents),
        "base_currency_code": d.base_currency_code,
        "base_subtotal": money(d.subtotal_cents),
        "base_discount_amount": money(-d.discount_cents),
        "base_tax_amount": money(d.tax_cents),
        "base_shipping_amount": money(d.shipping_cents),
        "base_grand_total": money(d.grand_total_cents),
        "items": document_items(kind, id).await?,
    });
    if kind == "creditmemo" {
        found["adjustment_positive"] = json!(money(d.order_adjustment_positive_cents));
        found["adjustment_negative"] = json!(money(d.order_adjustment_negative_cents));
        found["base_adjustment_positive"] = json!(money(d.adjustment_positive_cents));
        found["base_adjustment_negative"] = json!(money(d.adjustment_negative_cents));
    }
    Ok(found)
}

pub async fn shipment(id: i64) -> ApiResult<Value> {
    let (order_id, created_at, tracks): (i64, i64, String) =
        sqlx::query_as("SELECT order_id, created_at, tracks FROM sales_shipments WHERE entity_id = $1")
            .bind(id)
            .fetch_optional(pool()?)
            .await?
            .ok_or_else(missing)?;
    Ok(json!({
        "entity_id": id,
        "order_id": order_id,
        "created_at": created_at,
        "tracks": larust_support::serde_json::from_str::<Value>(&tracks).unwrap_or_default(),
        "items": document_items("shipment", id).await?,
    }))
}
