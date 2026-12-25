//! Quick search in PostgreSQL (see migration 0002).
use larust_support::orm::{pool, sqlx};

use super::{opensearch, ApiResult};
use crate::models::product::COLUMNS;
use crate::models::Product;

const WORDS: usize = 10;

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

type Phrase = (Vec<String>, Vec<String>);

/// What the shop owner says about words, with the search term itself.
struct Term {
    /// Without accents, as synonyms are compared.
    plain: Vec<String>,
    /// As typed, in lower case.
    typed: Vec<String>,
    /// Groups of phrases that mean the same: without accents, and as written.
    synonyms: Vec<Vec<Phrase>>,
}

async fn read(term: &str) -> ApiResult<Term> {
    let store = super::store::current().await?.id;
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT 'term', lower($1), unaccent(lower($1)) \
         UNION ALL SELECT 'same', lower(words), unaccent(lower(words)) FROM search_synonyms WHERE store_id IN (0, $2)",
    )
    .bind(term)
    .bind(store)
    .fetch_all(pool()?)
    .await?;
    // Taking the accents off could change how many words there are.
    let both = |typed: &str, plain: &str| {
        let (typed, plain) = (words(typed), words(plain));
        (if plain.len() == typed.len() { plain } else { typed.clone() }, typed)
    };
    let (mut plain, mut typed) = rows.iter().find(|r| r.0 == "term").map(|r| both(&r.1, &r.2)).unwrap_or_default();
    plain.truncate(WORDS);
    typed.truncate(WORDS);
    let group = |r: &(String, String, String)| -> Vec<Phrase> {
        r.1.split(',').zip(r.2.split(',')).map(|(typed, plain)| both(typed, plain)).filter(|(p, _)| !p.is_empty()).collect()
    };
    let synonyms = rows.iter().filter(|r| r.0 == "same").map(group).collect();
    Ok(Term { plain, typed, synonyms })
}

impl Term {
    /// From left to right: how many words a part has, and other ways to say
    /// it. The longest phrase wins.
    fn parts(&self) -> Vec<(&[String], Vec<&Vec<String>>)> {
        let (mut parts, mut at) = (Vec::new(), 0);
        while at < self.plain.len() {
            let rest = &self.plain[at..];
            let phrases = self.synonyms.iter().flat_map(|g| g.iter().map(move |p| (g, p))).filter(|(_, p)| rest.starts_with(&p.0));
            let length = phrases.clone().map(|(_, p)| p.0.len()).max().unwrap_or(1);
            let mut others: Vec<&Vec<String>> = Vec::new();
            for (group, _) in phrases.filter(|(_, p)| p.0.len() == length) {
                others.extend(group.iter().filter(|p| !rest.starts_with(&p.0)).map(|p| &p.1));
            }
            others.sort();
            others.dedup();
            others.truncate(20);
            parts.push((&self.typed[at..at + length], others));
            at += length;
        }
        parts
    }
}

/// Each word becomes a quoted prefix term, so user input is never read as
/// query syntax. All words must match, themselves or as a synonym.
pub async fn match_query(term: &str) -> ApiResult<Option<String>> {
    let term = read(term).await?;
    let all = |words: &[String]| format!("({})", words.iter().map(|w| format!("'{w}':*")).collect::<Vec<_>>().join(" & "));
    let parts: Vec<String> = term
        .parts()
        .into_iter()
        .map(|(own, others)| {
            let ways: Vec<String> = std::iter::once(all(own)).chain(others.into_iter().map(|p| all(p))).collect();
            format!("({})", ways.join(" | "))
        })
        .collect();
    Ok((!parts.is_empty()).then(|| parts.join(" & ")))
}

/// The term in the ways it can be said, for engines without groups of their own.
pub async fn phrases(term: &str) -> ApiResult<Vec<String>> {
    let term = read(term).await?;
    let mut ways = vec![String::new()];
    for (own, others) in term.parts() {
        let forms: Vec<String> = std::iter::once(own.join(" ")).chain(others.iter().map(|p| p.join(" "))).collect();
        ways = forms.iter().flat_map(|f| ways.iter().map(move |w| format!("{w} {f}").trim().to_string())).take(20).collect();
    }
    Ok(ways)
}

/// Matches in the general index, except for products this store view renames,
/// which are matched by their own document.
const MATCHES: &str = "FROM product_search m CROSS JOIN to_tsquery('shop', $1) q \
    JOIN store_products p ON p.id = m.product_id AND p.store_id = $2 \
    WHERE m.document @@ q AND p.status = 1 AND m.store_id = CASE WHEN EXISTS (SELECT 1 FROM product_store_values v \
        WHERE v.product_id = m.product_id AND v.store_id = $2 AND v.name IS NOT NULL) THEN $2 ELSE 0 END";

/// Enabled products matching `term`, best first, plus the total count.
pub async fn products(term: &str, limit: i64, offset: i64) -> ApiResult<(Vec<Product>, i64)> {
    if opensearch::configured() && !term.trim().is_empty() {
        // The error is already logged; PostgreSQL still answers the shopper.
        if let Ok((ids, total)) = opensearch::search(term, limit, offset).await {
            return Ok((load(&ids).await?, total));
        }
    }
    let Some(query) = match_query(term).await? else {
        return Ok((Vec::new(), 0));
    };
    let store = super::store::current().await?;
    // Every value is bound; only constants are interpolated.
    let items: Vec<Product> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} {MATCHES} ORDER BY ts_rank(m.document, q) DESC, p.id LIMIT $3 OFFSET $4"
    )))
    .bind(&query)
    .bind(store.id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool()?)
    .await?;
    let (total,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) {MATCHES}")))
        .bind(&query)
        .bind(store.id)
        .fetch_one(pool()?)
        .await?;
    Ok((items, total))
}

/// The enabled products with these ids, in the given order.
async fn load(ids: &[i64]) -> ApiResult<Vec<Product>> {
    let mut items = Vec::with_capacity(ids.len());
    for id in ids {
        let found: Option<Product> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM store_products p WHERE p.id = $1 AND p.store_id = $2 AND p.status = 1"
        )))
        .bind(id)
        .bind(super::store::current().await?.id)
        .fetch_optional(pool()?)
        .await?;
        items.extend(found);
    }
    Ok(items)
}
