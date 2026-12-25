//! Magento_CatalogRule and Magento_SalesRule: matching and price arithmetic.
use larust_support::orm::{pool, sqlx};

use super::checkout::Line;
use super::store::{self, Store};
use super::{currency, ApiResult};

type Tx<'a> = sqlx::Transaction<'a, sqlx::Any>;

/// `amount` hundredths of a percent of `cents`, rounded half up.
fn percent_of(cents: i64, amount: i64) -> i64 {
    ((i128::from(cents) * i128::from(amount) + 5_000) / 10_000) as i64
}

/// A catalog rule's price; rules never raise a price or make it negative.
pub fn catalog_price(price: i64, action: &str, amount: i64) -> i64 {
    match action {
        "by_percent" => price - percent_of(price, amount),
        "to_percent" => percent_of(price, amount),
        "by_fixed" => price - amount,
        "to_fixed" => amount,
        _ => price,
    }
    .clamp(0, price)
}

#[derive(sqlx::FromRow)]
struct CatalogRule {
    rule_id: i64,
    simple_action: String,
    amount: i64,
    stop_rules_processing: i64,
}

const CATALOG_RULES: &str = "SELECT rule_id, simple_action, amount, stop_rules_processing \
    FROM catalog_rules WHERE is_active = 1 AND COALESCE(from_date, '0000-01-01') <= $1 \
    AND COALESCE(to_date, '9999-12-31') >= $2 \
    AND (group_ids = '[]' OR $3 IN (SELECT value::BIGINT FROM jsonb_array_elements_text(group_ids::JSONB))) \
    AND (website_ids = '[]' OR $4 IN (SELECT value::BIGINT FROM jsonb_array_elements_text(website_ids::JSONB))) \
    ORDER BY sort_order, rule_id";

/// Bundles are left out: their price is the sum of their components.
const CATALOG_MATCHES: &str = "SELECT p.id, b.price_cents FROM products p \
    JOIN product_regular_prices b ON b.product_id = p.id AND b.website_id = $1 \
    JOIN catalog_rules r ON r.rule_id = $2 \
    WHERE p.type_id <> 'bundle' AND ($3 IS NULL OR p.sku = $4) \
    AND (r.skus = '[]' OR p.sku IN (SELECT value FROM jsonb_array_elements_text(r.skus::JSONB))) \
    AND (r.category_ids = '[]' OR p.id IN (SELECT x.product_id FROM category_product_index x \
        WHERE x.category_id IN (SELECT value::BIGINT FROM jsonb_array_elements_text(r.category_ids::JSONB))))";

/// Recomputes the catalog rule prices of one product, or of all of them.
/// Three days are stored, so prices change at midnight without a job running.
pub async fn reindex(sku: Option<&str>) -> ApiResult<()> {
    let unit = store::current().await?.base_unit();
    let mut tx = pool()?.begin().await?;
    // One at a time: two of them would insert the same rows.
    sqlx::query("SELECT pg_advisory_xact_lock(1)").execute(&mut *tx).await?;
    sqlx::query(
        "DELETE FROM catalogrule_product_price \
         WHERE $1 IS NULL OR product_id = (SELECT id FROM products WHERE sku = $2)",
    )
    .bind(sku)
    .bind(sku)
    .execute(&mut *tx)
    .await?;
    let (yesterday, today, tomorrow): (String, String, String) =
        sqlx::query_as("SELECT day_of(unixepoch() - 86400), today(), day_of(unixepoch() + 86400)")
            .fetch_one(&mut *tx)
            .await?;
    let groups: Vec<(i64,)> = sqlx::query_as("SELECT id FROM customer_groups").fetch_all(&mut *tx).await?;
    let websites: Vec<(i64,)> = sqlx::query_as("SELECT id FROM websites").fetch_all(&mut *tx).await?;
    // Which products a rule covers depends on neither the day nor the group.
    let mut covered: std::collections::HashMap<(i64, i64), Vec<(i64, i64)>> = Default::default();
    let mut slots = Vec::new();
    for day in [yesterday, today, tomorrow] {
        for (website,) in &websites {
            slots.extend(groups.iter().map(|(group,)| (day.clone(), *website, *group)));
        }
    }
    for (day, website, group) in slots {
        let rules: Vec<CatalogRule> =
            sqlx::query_as(CATALOG_RULES).bind(&day).bind(&day).bind(group).bind(website).fetch_all(&mut *tx).await?;
        // product id -> (price so far, no further rules)
        let mut prices = std::collections::BTreeMap::new();
        for rule in &rules {
            if !covered.contains_key(&(rule.rule_id, website)) {
                let matches = sqlx::query_as(CATALOG_MATCHES)
                    .bind(website)
                    .bind(rule.rule_id)
                    .bind(sku)
                    .bind(sku)
                    .fetch_all(&mut *tx)
                    .await?;
                covered.insert((rule.rule_id, website), matches);
            }
            for &(id, regular) in &covered[&(rule.rule_id, website)] {
                let entry = prices.entry(id).or_insert((regular, false));
                if !entry.1 {
                    let price = catalog_price(entry.0, &rule.simple_action, rule.amount);
                    entry.0 = currency::round(price, unit).min(regular);
                    entry.1 = rule.stop_rules_processing == 1;
                }
            }
        }
        for (id, (price, _)) in prices {
            sqlx::query(
                "INSERT INTO catalogrule_product_price (product_id, website_id, group_id, rule_date, price_cents) \
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(id)
            .bind(website)
            .bind(group)
            .bind(&day)
            .bind(price)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

/// The same for a product and its variants.
pub async fn reindex_family(parent: i64) -> ApiResult<()> {
    let skus: Vec<(String,)> = sqlx::query_as(
        "SELECT sku FROM products WHERE id = $1 OR id IN (SELECT child_id FROM product_relations WHERE parent_id = $1)",
    )
    .bind(parent)
    .fetch_all(pool()?)
    .await?;
    for (sku,) in skus {
        crate::controllers::catalog_controller::reindex_product(&sku).await?;
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
pub struct SalesRule {
    pub rule_id: i64,
    pub coupon_code: Option<String>,
    pub simple_action: String,
    pub amount: i64,
    pub discount_qty: i64,
    pub discount_step: i64,
    pub stop_rules_processing: i64,
}

/// Rules this cart qualifies for. Coupon rules need the cart's code, and
/// per-customer limits only bind signed-in customers, as in Magento.
const SALES_RULES: &str = "SELECT r.rule_id, r.coupon_code, r.simple_action, r.amount, \
    r.discount_qty, r.discount_step, r.stop_rules_processing \
    FROM sales_rules r JOIN quotes q ON q.id = $1 \
    LEFT JOIN customers c ON c.id = q.customer_id \
    WHERE r.is_active = 1 AND r.min_subtotal_cents <= $2 \
    AND (r.website_ids = '[]' OR q.website_id IN (SELECT value::BIGINT FROM jsonb_array_elements_text(r.website_ids::JSONB))) \
    AND (r.group_ids = '[]' OR COALESCE(c.group_id, 0) IN (SELECT value::BIGINT FROM jsonb_array_elements_text(r.group_ids::JSONB))) \
    AND COALESCE(r.from_date, '0000-01-01') <= today() \
    AND COALESCE(r.to_date, '9999-12-31') >= today() \
    AND (r.coupon_code IS NULL OR r.coupon_code = q.coupon_code) \
    AND (r.uses_per_coupon = 0 OR r.times_used < r.uses_per_coupon) \
    AND (r.uses_per_customer = 0 OR q.customer_id IS NULL OR r.uses_per_customer > ( \
        SELECT COUNT(*) FROM sales_order_rules u JOIN sales_orders o ON o.entity_id = u.order_id \
        WHERE u.rule_id = r.rule_id AND o.customer_id = q.customer_id AND o.status <> 'canceled')) \
    ORDER BY r.sort_order, r.rule_id";

const SALES_MATCHES: &str = "SELECT i.item_id FROM quote_items i \
    JOIN products p ON p.id = i.product_id JOIN sales_rules r ON r.rule_id = $1 \
    WHERE i.quote_id = $2 \
    AND (r.skus = '[]' OR p.sku IN (SELECT value FROM jsonb_array_elements_text(r.skus::JSONB))) \
    AND (r.category_ids = '[]' OR p.id IN (SELECT x.product_id FROM category_product_index x \
        WHERE x.category_id IN (SELECT value::BIGINT FROM jsonb_array_elements_text(r.category_ids::JSONB))))";

/// What `rule` takes off each line, given what is `left` of each line's price
/// after earlier rules. `matched` marks the lines the rule covers.
pub fn line_discounts(rule: &SalesRule, lines: &[Line], left: &[i64], matched: &[bool], unit: i64) -> Vec<i64> {
    // cart_fixed is one amount for the whole cart, spent line by line.
    let mut cart_amount = rule.amount;
    lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            if !matched[i] || line.qty == 0 {
                return 0;
            }
            let units = if rule.discount_qty > 0 { line.qty.min(rule.discount_qty) } else { line.qty };
            let wanted = match rule.simple_action.as_str() {
                "by_percent" => {
                    let base = (i128::from(left[i]) * i128::from(units) / i128::from(line.qty)) as i64;
                    percent_of(base, rule.amount)
                }
                "by_fixed" => rule.amount.saturating_mul(units),
                "cart_fixed" => cart_amount,
                "buy_x_get_y" if rule.discount_step > 0 && rule.amount > 0 => {
                    let (x, y) = (rule.discount_step, rule.amount);
                    let free = units / (x + y) * y + (units % (x + y) - x).max(0);
                    line.price_cents * free
                }
                _ => 0,
            };
            let taken = currency::round(wanted, unit).clamp(0, left[i]);
            if rule.simple_action == "cart_fixed" {
                cart_amount -= taken;
            }
            taken
        })
        .collect()
}

#[derive(Default)]
pub struct Discount {
    pub cents: i64,
    /// Rules that took something off.
    pub rule_ids: Vec<i64>,
    /// The cart's coupon belongs to a rule it qualifies for.
    pub coupon_valid: bool,
}

pub async fn cart_discount(
    tx: &mut Tx<'_>,
    store: &Store,
    quote_id: &str,
    lines: &[Line],
) -> ApiResult<Discount> {
    let unit = store.base_unit();
    let subtotal: i64 = lines.iter().map(|l| l.price_cents * l.qty).sum();
    let rules: Vec<SalesRule> =
        sqlx::query_as(SALES_RULES).bind(quote_id).bind(subtotal).fetch_all(&mut **tx).await?;
    let mut left: Vec<i64> = lines.iter().map(|l| l.price_cents * l.qty).collect();
    let mut result = Discount {
        coupon_valid: rules.iter().any(|r| r.coupon_code.is_some()),
        ..Discount::default()
    };
    for rule in &rules {
        let items: Vec<(i64,)> =
            sqlx::query_as(SALES_MATCHES).bind(rule.rule_id).bind(quote_id).fetch_all(&mut **tx).await?;
        let matched: Vec<bool> = lines.iter().map(|l| items.contains(&(l.item_id,))).collect();
        let taken = line_discounts(rule, lines, &left, &matched, unit);
        for (rest, cents) in left.iter_mut().zip(&taken) {
            *rest -= cents;
        }
        let cents: i64 = taken.iter().sum();
        if cents > 0 {
            result.cents += cents;
            result.rule_ids.push(rule.rule_id);
        }
        if rule.stop_rules_processing == 1 && !items.is_empty() {
            break;
        }
    }
    Ok(result)
}

/// Records that an order used these rules. The limits are checked again, now
/// with each rule locked: another order may have used one up meanwhile.
pub async fn record_use(tx: &mut Tx<'_>, order_id: i64, rule_ids: &[i64]) -> ApiResult<()> {
    let mut rule_ids = rule_ids.to_vec();
    // Always in the same order, so two orders cannot wait for each other.
    rule_ids.sort_unstable();
    for rule_id in rule_ids {
        let used = sqlx::query(
            "UPDATE sales_rules SET times_used = times_used + 1 \
             WHERE rule_id = $1 AND (uses_per_coupon = 0 OR times_used < uses_per_coupon)",
        )
        .bind(rule_id)
        .execute(&mut **tx)
        .await?;
        let (allowed,): (i64,) = sqlx::query_as(
            "SELECT (r.uses_per_customer = 0 OR o.customer_id IS NULL OR r.uses_per_customer > ( \
                SELECT COUNT(*) FROM sales_order_rules u JOIN sales_orders x ON x.entity_id = u.order_id \
                WHERE u.rule_id = r.rule_id AND x.customer_id = o.customer_id AND x.status <> 'canceled'))::INT \
             FROM sales_rules r JOIN sales_orders o ON o.entity_id = $1 WHERE r.rule_id = $2",
        )
        .bind(order_id)
        .bind(rule_id)
        .fetch_one(&mut **tx)
        .await?;
        if used.rows_affected() == 0 || allowed == 0 {
            return Err(super::ApiError::bad_request("The coupon code isn't valid anymore. Remove it to continue."));
        }
        sqlx::query("INSERT INTO sales_order_rules (order_id, rule_id) VALUES ($1, $2)")
            .bind(order_id)
            .bind(rule_id)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

/// Gives the uses back when an order is canceled.
pub async fn release_use(tx: &mut Tx<'_>, order_id: i64) -> ApiResult<()> {
    sqlx::query(
        "UPDATE sales_rules SET times_used = GREATEST(times_used - 1, 0) \
         WHERE rule_id IN (SELECT rule_id FROM sales_order_rules WHERE order_id = $1)",
    )
    .bind(order_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
