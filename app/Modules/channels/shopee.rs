//! Shopee Open Platform v2.
use larust_support::serde_json::{json, Value};

use super::{amount, client, hex, hmac, refused, same, seconds, send, setting, setting_or, text};
use super::{Answer, Channel, Line, Listing, Order, State, Tokens};
use crate::services::ApiResult;

pub struct Shopee;

/// The common parameters. Shop calls are signed with token and shop.
fn address(path: &str, now: i64, token: Option<&str>) -> ApiResult<(String, Vec<(&'static str, String)>)> {
    let (partner, key) = (setting("SHOPEE_PARTNER_ID")?, setting("SHOPEE_PARTNER_KEY")?);
    let time = now.to_string();
    let mut query = vec![("partner_id", partner.clone()), ("timestamp", time.clone())];
    let mut signed = format!("{partner}{path}{time}");
    if let Some(token) = token {
        let shop = setting("SHOPEE_SHOP_ID")?;
        signed.push_str(&format!("{token}{shop}"));
        query.extend([("access_token", token.to_string()), ("shop_id", shop)]);
    }
    query.push(("sign", hex(&hmac(&key, &[signed.as_bytes()]))));
    Ok((format!("{}{path}", setting_or("SHOPEE_API_URL", "https://partner.shopeemobile.com")), query))
}

fn checked(answer: Value) -> ApiResult<Value> {
    let failures = answer["response"]["failure_list"].as_array().is_some_and(|f| !f.is_empty());
    if answer["error"].as_str().is_some_and(|e| !e.is_empty()) || failures {
        let why = if failures { &answer["response"]["failure_list"] } else { &answer["message"] };
        return Err(refused("shopee", &answer["error"], why));
    }
    Ok(answer)
}

fn id(value: &str) -> i64 {
    value.parse().unwrap_or(0)
}

async fn post(path: &str, token: &str, body: Value) -> ApiResult<()> {
    let (url, query) = address(path, seconds(), Some(token))?;
    checked(send("shopee", client().post(url).query(&query).json(&body)).await?).map(|_| ())
}

impl Channel for Shopee {
    fn name(&self) -> &'static str {
        "shopee"
    }

    /// Signed over the address it was sent to, so that has to be known.
    fn verify(&self, authorization: &str, body: &[u8]) -> bool {
        let url = setting_or("SHOPEE_WEBHOOK_URL", "");
        // The push key is another one when the app was given its own.
        let key = setting_or("SHOPEE_PUSH_KEY", &setting_or("SHOPEE_PARTNER_KEY", ""));
        !url.is_empty() && same(authorization, &key, &[url.as_bytes(), b"|", body])
    }

    /// Code 3 is a change of an order's status.
    fn order_id(&self, message: &Value) -> Option<String> {
        let ours = text(&message["shop_id"]) == setting_or("SHOPEE_SHOP_ID", "");
        let order = text(&message["data"]["ordersn"]);
        (message["code"] == 3 && ours && !order.is_empty()).then_some(order)
    }

    fn order<'a>(&'a self, token: &'a str, id: &'a str) -> Answer<'a, Order> {
        Box::pin(async move {
            let (url, mut query) = address("/api/v2/order/get_order_detail", seconds(), Some(token))?;
            query.extend([("order_sn_list", id.to_string()), ("response_optional_fields", "item_list".into())]);
            let answer = checked(send("shopee", client().get(url).query(&query)).await?)?;
            let order = &answer["response"]["order_list"][0];
            let status = text(&order["order_status"]);
            let state = match status.as_str() {
                "" => return Err(refused("shopee", &json!("no such order"), &json!(id))),
                "CANCELLED" => State::Cancelled,
                "SHIPPED" | "TO_CONFIRM_RECEIVE" | "TO_RETURN" | "COMPLETED" => State::Shipped,
                _ => State::Open,
            };
            let lines: Vec<Line> = super::joined(order["item_list"].as_array().into_iter().flatten().map(|l| {
                let model = Some(text(&l["model_id"])).filter(|m| m != "0").unwrap_or_default();
                (text(&l["item_id"]), model, l["model_quantity_purchased"].as_i64().unwrap_or(0))
            }));
            Ok(Order { state, status, lines })
        })
    }

    fn set_stock<'a>(&'a self, token: &'a str, listing: &'a Listing, qty: i64) -> Answer<'a, ()> {
        Box::pin(post("/api/v2/product/update_stock", token, json!({
            "item_id": id(&listing.item),
            "stock_list": [{ "model_id": id(&listing.sku), "seller_stock": [{ "stock": qty }] }],
        })))
    }

    fn set_price<'a>(&'a self, token: &'a str, listing: &'a Listing, cents: i64) -> Answer<'a, ()> {
        let price: f64 = amount(cents).parse().unwrap_or_default();
        Box::pin(post("/api/v2/product/update_price", token, json!({
            "item_id": id(&listing.item),
            "price_list": [{ "model_id": id(&listing.sku), "original_price": price }],
        })))
    }

    fn refresh<'a>(&'a self, token: &'a str) -> Answer<'a, Tokens> {
        Box::pin(async move {
            let now = seconds();
            let (url, query) = address("/api/v2/auth/access_token/get", now, None)?;
            let body = json!({ "refresh_token": token, "partner_id": id(&setting("SHOPEE_PARTNER_ID")?),
                "shop_id": id(&setting("SHOPEE_SHOP_ID")?) });
            let answer = checked(send("shopee", client().post(url).query(&query).json(&body)).await?)?;
            Ok(Tokens {
                access: text(&answer["access_token"]),
                refresh: text(&answer["refresh_token"]),
                expires_at: now + answer["expire_in"].as_i64().unwrap_or(0),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_as_documented() {
        std::env::set_var("SHOPEE_PARTNER_ID", "100");
        std::env::set_var("SHOPEE_PARTNER_KEY", "secret");
        std::env::set_var("SHOPEE_SHOP_ID", "7");
        let (_, query) = address("/api/v2/product/update_stock", 1700000000, Some("tok")).unwrap();
        assert_eq!(query.last().unwrap().1, "65e0a0f2aa354f2bfaf0229142bdcaccb44fd9c475eb38296026466e57b9f4f3");
    }
}
