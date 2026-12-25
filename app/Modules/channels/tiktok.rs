//! TikTok Shop Partner API 202309.
use larust_support::serde_json::{json, Value};

use super::{amount, client, hex, hmac, refused, same, seconds, send, setting, setting_or, text};
use super::{Answer, Channel, Listing, Order, State, Tokens};
use crate::services::ApiResult;

pub struct TikTok;

/// The secret around path, sorted parameters and body, signed with the secret.
fn sign(secret: &str, path: &str, query: &[(&str, String)], body: &str) -> String {
    let mut sorted: Vec<_> = query.iter().collect();
    sorted.sort();
    let pairs: String = sorted.iter().map(|(k, v)| format!("{k}{v}")).collect();
    hex(&hmac(secret, &[format!("{secret}{path}{pairs}{body}{secret}").as_bytes()]))
}

async fn call(token: &str, path: &str, more: &[(&'static str, String)], body: Option<Value>) -> ApiResult<Value> {
    let mut query = vec![
        ("app_key", setting("TIKTOK_APP_KEY")?),
        ("timestamp", seconds().to_string()),
        ("shop_cipher", setting("TIKTOK_SHOP_CIPHER")?),
    ];
    query.extend(more.iter().cloned());
    let text = body.as_ref().map(Value::to_string).unwrap_or_default();
    query.push(("sign", sign(&setting("TIKTOK_APP_SECRET")?, path, &query, &text)));
    let url = format!("{}{path}", setting_or("TIKTOK_API_URL", "https://open-api.tiktokglobalshop.com"));
    let request = if body.is_some() { client().post(url).body(text) } else { client().get(url) };
    let request = request.query(&query).header("content-type", "application/json").header("x-tts-access-token", token);
    checked(send("tiktok", request).await?)
}

fn checked(answer: Value) -> ApiResult<Value> {
    if answer["code"] != 0 {
        return Err(refused("tiktok", &answer["code"], &answer["message"]));
    }
    match answer["data"]["errors"].as_array().filter(|e| !e.is_empty()) {
        Some(errors) => Err(refused("tiktok", &errors[0]["code"], &errors[0]["message"])),
        None => Ok(answer),
    }
}

impl Channel for TikTok {
    fn name(&self) -> &'static str {
        "tiktok"
    }

    fn verify(&self, authorization: &str, body: &[u8]) -> bool {
        let (key, secret) = (setting_or("TIKTOK_APP_KEY", ""), setting_or("TIKTOK_APP_SECRET", ""));
        same(authorization, &secret, &[key.as_bytes(), body])
    }

    /// TikTok advises against going by the number of the message type.
    fn order_id(&self, message: &Value) -> Option<String> {
        Some(text(&message["data"]["order_id"])).filter(|id| !id.is_empty())
    }

    fn order<'a>(&'a self, token: &'a str, id: &'a str) -> Answer<'a, Order> {
        Box::pin(async move {
            let answer = call(token, "/order/202309/orders", &[("ids", id.to_string())], None).await?;
            let order = &answer["data"]["orders"][0];
            let status = text(&order["status"]);
            let state = match status.as_str() {
                "" => return Err(refused("tiktok", &json!("no such order"), &json!(id))),
                "CANCELLED" => State::Cancelled,
                "IN_TRANSIT" | "DELIVERED" | "COMPLETED" => State::Shipped,
                _ => State::Open,
            };
            // Each line is one unit.
            let units = order["line_items"].as_array().into_iter().flatten();
            let lines = super::joined(units.filter(|l| l["display_status"] != "CANCELLED")
                .map(|l| (text(&l["product_id"]), text(&l["sku_id"]), 1)));
            Ok(Order { state, status, lines })
        })
    }

    fn set_stock<'a>(&'a self, token: &'a str, listing: &'a Listing, qty: i64) -> Answer<'a, ()> {
        Box::pin(async move {
            let mut place = json!({ "quantity": qty });
            // Only needed by shops with several warehouses.
            let warehouse = setting_or("TIKTOK_WAREHOUSE_ID", "");
            if !warehouse.is_empty() {
                place["warehouse_id"] = json!(warehouse);
            }
            let path = format!("/product/202309/products/{}/inventory/update", listing.item);
            call(token, &path, &[], Some(json!({ "skus": [{ "id": listing.sku, "inventory": [place] }] }))).await.map(|_| ())
        })
    }

    fn set_price<'a>(&'a self, token: &'a str, listing: &'a Listing, cents: i64) -> Answer<'a, ()> {
        Box::pin(async move {
            let price = json!({ "amount": amount(cents), "currency": setting_or("CHANNEL_CURRENCY", "VND") });
            let path = format!("/product/202309/products/{}/prices/update", listing.item);
            call(token, &path, &[], Some(json!({ "skus": [{ "id": listing.sku, "price": price }] }))).await.map(|_| ())
        })
    }

    fn refresh<'a>(&'a self, token: &'a str) -> Answer<'a, Tokens> {
        Box::pin(async move {
            let url = format!("{}/api/v2/token/refresh", setting_or("TIKTOK_AUTH_URL", "https://auth.tiktok-shops.com"));
            let query = [
                ("app_key", setting("TIKTOK_APP_KEY")?),
                ("app_secret", setting("TIKTOK_APP_SECRET")?),
                ("refresh_token", token.to_string()),
                ("grant_type", "refresh_token".into()),
            ];
            let answer = checked(send("tiktok", client().get(url).query(&query)).await?)?;
            let data = &answer["data"];
            Ok(Tokens {
                access: text(&data["access_token"]),
                refresh: text(&data["refresh_token"]),
                // A point in time, in spite of its name.
                expires_at: data["access_token_expire_in"].as_i64().unwrap_or(0),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_as_documented() {
        let query = [("timestamp", "1700000000".to_string()), ("app_key", "key".into()), ("shop_cipher", "c".into())];
        assert_eq!(sign("secret", "/product/202309/products/1/inventory/update", &query, "{}"), "a3d807fe5e0395266ee69a28f34d120d1473a288aedcd2b3f204bcfc4e480e8a");
    }
}
