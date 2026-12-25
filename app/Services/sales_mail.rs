//! Mails about invoices, shipments and credit memos, in the currency and with
//! the address of the order's store view.
use larust_support::mail::Mailable;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, Value};

use super::{currency, downloads, emails, store, ApiError, ApiResult};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Invoice,
    Shipment,
    Creditmemo,
}

struct Notice {
    subject: String,
    html: String,
}

impl Mailable for Notice {
    fn subject(&self) -> String {
        self.subject.clone()
    }

    fn html_body(&self) -> String {
        self.html.clone()
    }
}

/// Mails the customer about a document. `false` when the store has turned
/// this kind off (`sales_email/{kind}/enabled` = 0).
pub async fn send(kind: Kind, id: i64) -> ApiResult<bool> {
    let (name, table_query, title, setting) = match kind {
        Kind::Invoice => ("invoice", "SELECT order_id, order_grand_total_cents, '[]' FROM sales_invoices WHERE entity_id = $1",
            "Invoice", "sales_email/invoice/enabled"),
        Kind::Shipment => ("shipment", "SELECT order_id, 0, tracks FROM sales_shipments WHERE entity_id = $1",
            "Shipment", "sales_email/shipment/enabled"),
        Kind::Creditmemo => ("creditmemo",
            "SELECT order_id, order_grand_total_cents, '[]' FROM sales_creditmemos WHERE entity_id = $1",
            "Refund", "sales_email/creditmemo/enabled"),
    };
    let (order_id, total, tracks): (i64, i64, String) = sqlx::query_as(table_query)
        .bind(id)
        .fetch_optional(pool()?)
        .await?
        .ok_or_else(|| ApiError::not_found("The entity that was requested doesn't exist."))?;
    let (email, code, order_currency): (String, String, String) = sqlx::query_as(
        "SELECT o.customer_email, s.code, o.order_currency_code FROM sales_orders o \
         JOIN stores s ON s.id = o.store_id WHERE o.entity_id = $1",
    )
    .bind(order_id)
    .fetch_one(pool()?)
    .await?;
    let store = store::named(&code).await?;
    if store.config(setting) == Some("0") {
        return Ok(false);
    }

    let e = emails::escape;
    let mut html = format!("<p>{title} #{id} for your order #{order_id} at {}.</p><ul>", e(&store.name));
    let items: Vec<(String, i64)> = sqlx::query_as(
        "SELECT i.name, d.qty FROM sales_document_items d JOIN sales_order_items i ON i.item_id = d.order_item_id \
         WHERE d.kind = $1 AND d.document_id = $2 ORDER BY i.item_id",
    )
    .bind(name)
    .bind(id)
    .fetch_all(pool()?)
    .await?;
    for (name, qty) in items {
        html.push_str(&format!("<li>{qty} x {}</li>", e(&name)));
    }
    html.push_str("</ul>");
    if kind == Kind::Shipment {
        for track in serde_json::from_str::<Vec<Value>>(&tracks).unwrap_or_default() {
            let text = |key: &str| e(track[key].as_str().unwrap_or_default());
            html.push_str(&format!("<p>{}: {}</p>", text("title"), text("track_number")));
        }
    } else {
        html.push_str(&format!("<p>Total: {}</p>", currency::format(total, &order_currency)));
    }
    if kind == Kind::Invoice {
        for (title, url) in downloads::ready(order_id, &store).await? {
            html.push_str(&format!("<p>Download: <a href=\"{}\">{}</a></p>", e(&url), e(&title)));
        }
    }
    emails::send(&email, Notice { subject: format!("{title} for order #{order_id}"), html }).await;
    Ok(true)
}

/// After a document was saved: a mail problem must not look like a failure.
pub async fn notify(kind: Kind, id: i64) {
    if let Err(error) = send(kind, id).await {
        eprintln!("document mail not sent: {}", error.1);
    }
}
