//! Lazada Open Platform.
use larust_support::serde_json::{json, Value};

use super::{amount, client, hex, hmac, refused, same, seconds, send, setting, setting_or, text};
use super::{Answer, Channel, Listing, Order, State, Tokens};
use crate::services::emails::escape;
use crate::services::ApiResult;

pub struct Lazada;

/// Path and sorted parameters, signed with the secret, in capitals.
fn sign(secret: &str, path: &str, query: &[(&str, String)]) -> String {
    let mut sorted: Vec<_> = query.iter().collect();
    sorted.sort();
    let pairs: String = sorted.iter().map(|(k, v)| format!("{k}{v}")).collect();
    hex(&hmac(secret, &[path.as_bytes(), pairs.as_bytes()])).to_uppercase()
}

async fn call(base: &str, path: &str, token: Option<&str>, more: &[(&'static str, String)], post: bool) -> ApiResult<Value> {
    let mut query = vec![
        ("app_key", setting("LAZADA_APP_KEY")?),
        ("timestamp", (seconds() * 1000).to_string()),
        ("sign_method", "sha256".into()),
    ];
    query.extend(token.map(|t| ("access_token", t.to_string())));
    query.extend(more.iter().cloned());
    query.push(("sign", sign(&setting("LAZADA_APP_SECRET")?, path, &query)));
    let url = format!("{base}{path}");
    let request = if post { client().post(url).form(&query) } else { client().get(url).query(&query) };
    let answer = send("lazada", request).await?;
    if text(&answer["code"]) != "0" {
        return Err(refused("lazada", &answer["code"], &answer["message"]));
    }
    Ok(answer)
}

fn base() -> String {
    setting_or("LAZADA_API_URL", "https://api.lazada.vn/rest")
}

/// One SKU with one new value.
async fn update(token: &str, listing: &Listing, field: &str, value: String) -> ApiResult<()> {
    let payload = format!(
        "<Request><Product><Skus><Sku><ItemId>{}</ItemId><SkuId>{}</SkuId><{field}>{value}</{field}></Sku></Skus></Product></Request>",
        escape(&listing.item), escape(&listing.sku),
    );
    call(&base(), "/product/price_quantity/update", Some(token), &[("payload", payload)], true).await.map(|_| ())
}

impl Channel for Lazada {
    fn name(&self) -> &'static str {
        "lazada"
    }

    fn verify(&self, authorization: &str, body: &[u8]) -> bool {
        let (key, secret) = (setting_or("LAZADA_APP_KEY", ""), setting_or("LAZADA_APP_SECRET", ""));
        same(authorization, &secret, &[key.as_bytes(), body])
    }

    fn order_id(&self, message: &Value) -> Option<String> {
        Some(text(&message["data"]["trade_order_id"])).filter(|id| !id.is_empty())
    }

    fn order<'a>(&'a self, token: &'a str, id: &'a str) -> Answer<'a, Order> {
        Box::pin(async move {
            let answer = call(&base(), "/order/items/get", Some(token), &[("order_id", id.to_string())], false).await?;
            // Each line is one unit with a status of its own.
            let all: Vec<&Value> = answer["data"].as_array().into_iter().flatten().collect();
            let status = |l: &Value| text(&l["status"]);
            let kept: Vec<&Value> = all.iter().copied().filter(|l| !status(l).starts_with("cancel")).collect();
            const HERE: [&str; 7] = ["unpaid", "pending", "topack", "packed", "toship", "ready_to_ship", "ready_to_ship_pending"];
            let state = match (all.is_empty(), kept.is_empty()) {
                (true, _) => return Err(refused("lazada", &json!("no such order"), &json!(id))),
                (_, true) => State::Cancelled,
                _ if kept.iter().any(|l| HERE.contains(&status(l).as_str())) => State::Open,
                _ => State::Shipped,
            };
            let lines = super::joined(kept.iter().map(|l| (text(&l["product_id"]), text(&l["sku_id"]), 1)));
            Ok(Order { state, status: status(kept.first().unwrap_or(&all[0])), lines })
        })
    }

    fn set_stock<'a>(&'a self, token: &'a str, listing: &'a Listing, qty: i64) -> Answer<'a, ()> {
        Box::pin(update(token, listing, "SellableQuantity", qty.to_string()))
    }

    fn set_price<'a>(&'a self, token: &'a str, listing: &'a Listing, cents: i64) -> Answer<'a, ()> {
        Box::pin(update(token, listing, "Price", amount(cents)))
    }

    fn refresh<'a>(&'a self, token: &'a str) -> Answer<'a, Tokens> {
        Box::pin(async move {
            let base = setting_or("LAZADA_AUTH_URL", "https://auth.lazada.com/rest");
            let answer = call(&base, "/auth/token/refresh", None, &[("refresh_token", token.to_string())], true).await?;
            Ok(Tokens {
                access: text(&answer["access_token"]),
                refresh: text(&answer["refresh_token"]),
                expires_at: seconds() + answer["expires_in"].as_i64().unwrap_or(0),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_as_documented() {
        let query = [("timestamp", "1700000000000".to_string()), ("app_key", "key".into()), ("payload", "<a/>".into())];
        assert_eq!(sign("secret", "/product/price_quantity/update", &query), "A142EDEC337F0F54BCD1453F5871A2A12F7F40BEB38372AB338187F1DE2252A1");
    }
}
