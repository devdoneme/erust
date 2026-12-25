//! Pictures of products (Magento's media gallery).
use std::collections::HashMap;
use std::path::PathBuf;

use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::{store::Store, ApiError, ApiResult};

type Tx<'a> = sqlx::Transaction<'a, sqlx::Any>;
pub const LARGEST: usize = 10 << 20;
const MOST: i64 = 50;

pub fn directory() -> PathBuf {
    match larust_support::config_env::env("MEDIA_DIR").as_str() {
        "" => crate::paths().join("storage/media"),
        path => PathBuf::from(path),
    }
}

/// Pictures waiting to be named in a CSV file.
pub fn waiting() -> PathBuf {
    crate::paths().storage().join("exchange/images")
}

pub fn failed(error: std::io::Error) -> ApiError {
    ApiError::from(larust_support::AppError::Internal(Box::new(error)))
}

/// By its first bytes, whatever its name says. No SVG: that can hold scripts.
fn extension(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0xFF, 0xD8, 0xFF, ..] => Some("jpg"),
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n', ..] => Some("png"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("gif"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("webp"),
        _ => None,
    }
}

/// Without accents, so that a name in Vietnamese stays readable.
pub async fn plain(name: &str) -> ApiResult<String> {
    Ok(sqlx::query_as::<_, (String,)>("SELECT unaccent($1)").bind(name).fetch_one(pool()?).await?.0)
}

/// The name a picture is kept under: `ao-thun-3f9c0d12ab45.jpg`.
pub fn name(given: &str, bytes: &[u8]) -> Result<String, &'static str> {
    if bytes.len() > LARGEST {
        return Err("a picture can have at most 10 MB");
    }
    let kind = extension(bytes).ok_or("pictures must be JPEG, PNG, WebP or GIF")?;
    let stem = given.rsplit_once('.').map_or(given, |(stem, _)| stem);
    let words: Vec<String> = stem.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect();
    let mut stem: String = words.join("-").chars().take(60).collect();
    if stem.is_empty() {
        stem = "image".into();
    }
    let hash: String = Sha256::digest(bytes).iter().take(6).map(|b| format!("{b:02x}")).collect();
    Ok(format!("{stem}-{hash}.{kind}"))
}

/// A name made by `name`, and so nothing outside the folder.
pub fn is_kept_name(name: &str) -> bool {
    name.len() <= 100
        && name.rsplit_once('.').is_some_and(|(stem, kind)| {
            ["jpg", "png", "gif", "webp"].contains(&kind)
                && !stem.is_empty()
                && stem.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// A file name of the shop's own: any letters, but no folders.
pub fn is_plain_name(name: &str) -> bool {
    (1..=150).contains(&name.len()) && !name.starts_with('.') && !name.contains(['/', '\\', ',']) && !name.contains(char::is_control)
}

pub async fn write(folder: PathBuf, name: &str, bytes: &[u8]) -> ApiResult<()> {
    tokio::fs::create_dir_all(&folder).await.map_err(failed)?;
    // Under a hidden name first, so nobody is shown half a picture.
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|_| ApiError::bad_request("No random numbers are available."))?;
    let partial = folder.join(format!(".{:016x}", u64::from_le_bytes(random)));
    let mut done = tokio::fs::write(&partial, bytes).await;
    if done.is_ok() {
        done = tokio::fs::rename(&partial, folder.join(name)).await;
    }
    if done.is_err() {
        let _ = tokio::fs::remove_file(&partial).await;
    }
    done.map_err(failed)
}

pub fn url(file: &str) -> String {
    format!("/media/catalog/product/{file}")
}

/// With the store's address in front, for those who are not on it.
pub fn full_url(store: &Store, file: &str) -> String {
    format!("{}{}", store.config("web/unsecure/base_url").unwrap_or_default().trim_end_matches('/'), url(file))
}

/// Adds a picture at the end, or in front of the others. One the product
/// already has is only moved. Returns its id.
pub async fn add(tx: &mut Tx<'_>, product: i64, file: &str, label: &str, first: bool) -> ApiResult<i64> {
    let (count, lowest, highest): (i64, i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COALESCE(MIN(position), 1), COALESCE(MAX(position), 0) FROM product_images WHERE product_id = $1 AND file <> $2",
    )
    .bind(product)
    .bind(file)
    .fetch_one(&mut **tx)
    .await?;
    if count >= MOST {
        return Err(ApiError::bad_request("A product can have at most 50 pictures."));
    }
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO product_images (product_id, file, label, position) VALUES ($1, $2, $3, $4) ON CONFLICT (product_id, file) \
         DO UPDATE SET position = CASE WHEN $5 = 1 THEN excluded.position ELSE product_images.position END RETURNING id",
    )
    .bind(product)
    .bind(file)
    .bind(label.trim())
    .bind(if first { lowest - 1 } else { highest + 1 })
    .bind(i64::from(first))
    .fetch_one(&mut **tx)
    .await?;
    Ok(id)
}

/// Removes a picture's file once no product shows it.
pub async fn forget(file: &str) -> ApiResult<()> {
    let (used,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM product_images WHERE file = $1").bind(file).fetch_one(pool()?).await?;
    if used == 0 && is_kept_name(file) {
        let _ = tokio::fs::remove_file(directory().join(file)).await;
    }
    Ok(())
}

fn list(ids: &[i64]) -> String {
    ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
}

/// (file, label) of each product's own pictures, the main one first.
pub async fn own(ids: &[i64]) -> ApiResult<HashMap<i64, Vec<(String, String)>>> {
    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT product_id, file, label FROM product_images WHERE product_id = ANY(string_to_array($1, ',')::BIGINT[]) ORDER BY position, id",
    )
    .bind(list(ids))
    .fetch_all(pool()?)
    .await?;
    let mut found: HashMap<i64, Vec<(String, String)>> = HashMap::new();
    for (id, file, label) in rows {
        found.entry(id).or_default().push((file, label));
    }
    Ok(found)
}

/// (file, label) of one picture for each product. A variant without its own
/// has its product's, and a product without any has a variant's.
pub async fn main(ids: &[i64]) -> ApiResult<HashMap<i64, (String, String)>> {
    let rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT DISTINCT ON (w.id) w.id, m.file, m.label FROM unnest(string_to_array($1, ',')::BIGINT[]) w(id) JOIN LATERAL ( \
            SELECT i.file, i.label, 0 AS far, i.position, i.id FROM product_images i WHERE i.product_id = w.id \
            UNION ALL SELECT i.file, i.label, 1, i.position, i.id FROM product_relations r \
                JOIN product_images i ON i.product_id = r.parent_id WHERE r.child_id = w.id \
            UNION ALL SELECT i.file, i.label, 2, i.position, i.id FROM product_relations r \
                JOIN product_images i ON i.product_id = r.child_id WHERE r.parent_id = w.id \
         ) m ON TRUE ORDER BY w.id, m.far, m.position, m.id",
    )
    .bind(list(ids))
    .fetch_all(pool()?)
    .await?;
    Ok(rows.into_iter().map(|(id, file, label)| (id, (file, label))).collect())
}

/// Gives product cards, which have an `id`, their `image`.
pub async fn decorate(cards: &mut [Value]) -> ApiResult<()> {
    let ids: Vec<i64> = cards.iter().filter_map(|c| c["id"].as_i64()).collect();
    if ids.is_empty() {
        return Ok(());
    }
    let found = main(&ids).await?;
    for card in cards {
        card["image"] = json!(card["id"].as_i64().and_then(|id| found.get(&id)).map(|(file, label)| json!({ "url": url(file), "label": label })));
    }
    Ok(())
}
