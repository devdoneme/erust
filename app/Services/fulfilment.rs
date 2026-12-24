//! Invoices, shipments and credit memos for all or part of an order.
//! Every operation is one transaction that starts by writing to the order, so
//! two requests cannot both fulfil the same units.
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use serde::Deserialize;

use super::{currency, ApiError, ApiResult};
use crate::models::product::money;

type Tx<'a> = sqlx::Transaction<'a, sqlx::Any>;

#[derive(Clone, Deserialize)]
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
}

impl Item {
    fn to_invoice(&self) -> i64 {
        self.qty_ordered - self.qty_invoiced - self.qty_canceled
    }
    /// Refunded units are taken from the unshipped ones first.
    fn to_ship(&self) -> i64 {
        (self.qty_ordered - self.qty_shipped - self.qty_refunded - self.qty_canceled).max(0)
    }
    fn to_refund(&self) -> i64 {
        self.qty_invoiced - self.qty_refunded
    }
}

/// Explains why a guarded lifecycle UPDATE matched nothing.
pub async fn refused(id: i64, action: &str) -> ApiResult<ApiError> {
    let found: Option<(String,)> = sqlx::query_as("SELECT status FROM sales_orders WHERE entity_id = ?")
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
         WHERE entity_id = ? AND status NOT IN ('canceled', 'closed')",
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
         qty_refunded, qty_canceled FROM sales_order_items WHERE order_id = ? ORDER BY item_id",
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
    unit: i64,
}

impl Amounts {
    fn grand_total(&self) -> i64 {
        self.subtotal - self.discount + self.tax + self.shipping
    }
}

type OrderTotals = (i64, i64, i64, i64, i64, i64, i64, i64, String, String);

/// Goods worth `value`, after goods worth `before` were already handled, in
/// both currencies. Shipping is the whole order's.
async fn amounts(tx: &mut Tx<'_>, order_id: i64, before: Pair, value: Pair) -> ApiResult<(Amounts, Amounts)> {
    let o: OrderTotals = sqlx::query_as(
        "SELECT subtotal_cents, discount_cents, tax_cents, shipping_cents, order_subtotal_cents, \
         order_discount_cents, order_tax_cents, order_shipping_cents, base_currency_code, \
         order_currency_code FROM sales_orders WHERE entity_id = ?",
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
        sqlx::query("INSERT INTO sales_document_items (kind, document_id, order_item_id, qty) VALUES (?, ?, ?, ?)")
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
    sqlx::query("UPDATE sales_orders SET invoiced = ?, shipped = ?, status = ? WHERE entity_id = ?")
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
    let all = items(&mut tx, order_id).await?;
    let chosen = choose(&all, wanted, Item::to_invoice, "invoice")?;
    let before = value(&all, |i| i.qty_invoiced);
    let mut a = amounts(&mut tx, order_id, before, value(&all, |i| chosen_qty(&chosen, i))).await?;
    if all.iter().any(|i| i.qty_invoiced > 0) {
        a.0.shipping = 0;
        a.1.shipping = 0;
    }
    let id = save_amounts(
        &mut tx,
        "INSERT INTO sales_invoices (order_id, subtotal_cents, discount_cents, tax_cents, \
         shipping_cents, grand_total_cents, order_subtotal_cents, order_discount_cents, order_tax_cents, \
         order_shipping_cents, order_grand_total_cents) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING entity_id",
        order_id,
        &a,
    )
    .await?;
    save_items(&mut tx, "invoice", id, &chosen,
        "UPDATE sales_order_items SET qty_invoiced = qty_invoiced + ? WHERE item_id = ?").await?;
    update_status(&mut tx, order_id).await?;
    tx.commit().await?;
    Ok(id)
}

pub async fn ship(order_id: i64, wanted: &[ItemQty], tracks: &Value) -> ApiResult<i64> {
    let mut tx = open(order_id, "ship").await?;
    let all = items(&mut tx, order_id).await?;
    let chosen = choose(&all, wanted, Item::to_ship, "ship")?;
    let (id,): (i64,) =
        sqlx::query_as("INSERT INTO sales_shipments (order_id, tracks) VALUES (?, ?) RETURNING entity_id")
            .bind(order_id)
            .bind(tracks.to_string())
            .fetch_one(&mut *tx)
            .await?;
    save_items(&mut tx, "shipment", id, &chosen,
        "UPDATE sales_order_items SET qty_shipped = qty_shipped + ? WHERE item_id = ?").await?;
    update_status(&mut tx, order_id).await?;
    tx.commit().await?;
    Ok(id)
}

#[derive(Default)]
pub struct Refund {
    pub items: Vec<ItemQty>,
    /// In the base currency, as in Magento. `None` refunds all the shipping not refunded yet, as Magento does.
    pub shipping_cents: Option<i64>,
    /// Shipped items that came back. Unshipped units always return to stock.
    pub return_to_stock: Vec<i64>,
}

/// Offline credit memo for invoiced units.
pub async fn refund(order_id: i64, wanted: &Refund) -> ApiResult<i64> {
    let mut tx = open(order_id, "refund").await?;
    let all = items(&mut tx, order_id).await?;
    let chosen = choose(&all, &wanted.items, Item::to_refund, "refund")?;
    if let Some(id) = wanted.return_to_stock.iter().find(|id| !chosen.iter().any(|c| c.order_item_id == **id)) {
        return Err(ApiError::bad_request(format!("Item {id} is not being refunded.")));
    }
    let before = value(&all, |i| i.qty_refunded);
    let mut a = amounts(&mut tx, order_id, before, value(&all, |i| chosen_qty(&chosen, i))).await?;
    let (refunded,): (i64,) =
        sqlx::query_as("SELECT COALESCE(SUM(shipping_cents), 0) FROM sales_creditmemos WHERE order_id = ?")
            .bind(order_id)
            .fetch_one(&mut *tx)
            .await?;
    let left = a.0.shipping - refunded;
    let shipping = wanted.shipping_cents.unwrap_or(left);
    if !(0..=left).contains(&shipping) {
        return Err(ApiError::bad_request(format!("At most {:.2} of shipping can be refunded.", money(left))));
    }
    a.1.shipping = slice(a.1.shipping, refunded, refunded + shipping, a.0.shipping, a.1.unit);
    a.0.shipping = shipping;
    let id = save_amounts(
        &mut tx,
        "INSERT INTO sales_creditmemos (order_id, subtotal_cents, discount_cents, tax_cents, \
         shipping_cents, grand_total_cents, order_subtotal_cents, order_discount_cents, order_tax_cents, \
         order_shipping_cents, order_grand_total_cents) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING entity_id",
        order_id,
        &a,
    )
    .await?;
    for c in &chosen {
        let Some(item) = all.iter().find(|i| i.item_id == c.order_item_id) else { continue };
        let units =
            if wanted.return_to_stock.contains(&c.order_item_id) { c.qty } else { c.qty.min(item.to_ship()) };
        restock(&mut tx, item, units).await?;
    }
    save_items(&mut tx, "creditmemo", id, &chosen,
        "UPDATE sales_order_items SET qty_refunded = qty_refunded + ? WHERE item_id = ?").await?;
    update_status(&mut tx, order_id).await?;
    tx.commit().await?;
    Ok(id)
}

/// Only untouched orders; returns the stock and the coupon uses.
pub async fn cancel(order_id: i64) -> ApiResult<()> {
    let mut tx = pool()?.begin().await?;
    let done = sqlx::query("UPDATE sales_orders SET status = 'canceled' WHERE entity_id = ? AND status = 'pending'")
        .bind(order_id)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() == 0 {
        drop(tx);
        return Err(refused(order_id, "cancel").await?);
    }
    for item in items(&mut tx, order_id).await? {
        restock(&mut tx, &item, item.qty_ordered).await?;
    }
    sqlx::query("UPDATE sales_order_items SET qty_canceled = qty_ordered WHERE order_id = ?")
        .bind(order_id)
        .execute(&mut *tx)
        .await?;
    super::price_rules::release_use(&mut tx, order_id).await?;
    tx.commit().await?;
    Ok(())
}

/// A bundle holds no stock itself: its components go back instead.
async fn restock(tx: &mut Tx<'_>, item: &Item, units: i64) -> ApiResult<()> {
    if units == 0 {
        return Ok(());
    }
    sqlx::query("UPDATE products SET qty = qty + ? WHERE id = ? AND type_id <> 'bundle'")
        .bind(units)
        .bind(item.product_id)
        .execute(&mut **tx)
        .await?;
    let components: Vec<(i64, i64)> =
        sqlx::query_as("SELECT product_id, qty FROM sales_order_components WHERE order_item_id = ?")
            .bind(item.item_id)
            .fetch_all(&mut **tx)
            .await?;
    for (product_id, taken) in components {
        sqlx::query("UPDATE products SET qty = qty + ? WHERE id = ?")
            .bind(taken * units / item.qty_ordered)
            .bind(product_id)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

async fn document_items(kind: &str, id: i64) -> ApiResult<Vec<Value>> {
    let rows: Vec<(i64, String, String, i64, i64)> = sqlx::query_as(
        "SELECT d.order_item_id, i.sku, i.name, i.order_price_cents, d.qty FROM sales_document_items d \
         JOIN sales_order_items i ON i.item_id = d.order_item_id \
         WHERE d.kind = ? AND d.document_id = ? ORDER BY d.order_item_id",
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
}

macro_rules! document {
    ($table:literal) => {
        concat!(
            "SELECT d.*, o.store_id, o.base_currency_code, o.order_currency_code FROM ", $table,
            " d JOIN sales_orders o ON o.entity_id = d.order_id WHERE d.entity_id = ?"
        )
    };
}

/// An invoice or a credit memo.
pub async fn money_document(kind: &'static str, id: i64) -> ApiResult<Value> {
    let query = if kind == "invoice" { document!("sales_invoices") } else { document!("sales_creditmemos") };
    let d: Document = sqlx::query_as(query).bind(id).fetch_optional(pool()?).await?.ok_or_else(missing)?;
    Ok(json!({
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
    }))
}

pub async fn shipment(id: i64) -> ApiResult<Value> {
    let (order_id, created_at, tracks): (i64, i64, String) =
        sqlx::query_as("SELECT order_id, created_at, tracks FROM sales_shipments WHERE entity_id = ?")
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
