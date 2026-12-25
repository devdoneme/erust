//! The action log: who changed what through the admin's side of the API.
//! `layer` opens a note for each request, the permission check fills in who it
//! is, and what turned out to be an admin's change is stored.
use std::cell::RefCell;
use std::net::SocketAddr;

use larust_http::axum::extract::{ConnectInfo, Request};
use larust_http::axum::http::Method;
use larust_http::axum::middleware::Next;
use larust_http::axum::response::Response;
use larust_support::orm::{pool, sqlx};

use super::{csv, ApiResult};

#[derive(Default, Clone)]
struct Note {
    username: String,
    resource: String,
    failed: bool,
    ip: String,
}

tokio::task_local! {
    static NOTE: RefCell<Note>;
}

/// Months stay as single entries this long before they are archived.
const KEEP_SECONDS: i64 = 60 * 24 * 3600;

/// The address the current change comes from; behind a proxy, the proxy's.
pub fn ip() -> String {
    NOTE.try_with(|n| n.borrow().ip.clone()).unwrap_or_default()
}

/// Says who the current request is from and what it needs.
pub fn note(username: &str, resource: &str) {
    let _ = NOTE.try_with(|n| {
        let mut n = n.borrow_mut();
        // After signing in, the page to go to is chosen by what is allowed there.
        if n.resource == "sign-in" {
            return;
        }
        n.username = username.into();
        n.resource = resource.into();
    });
}

pub fn sign_in(username: &str, succeeded: bool) {
    note(username, "sign-in");
    let _ = NOTE.try_with(|n| n.borrow_mut().failed = !succeeded);
}

fn is_logged(method: &Method, path: &str) -> bool {
    // A till asks for a new total at every key; reading notices changes nothing.
    if path.ends_with("/preview") || path.contains("/system/notices") || path.ends_with("/account/layout") {
        return false;
    }
    !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) || path.contains("/export")
}

pub async fn layer(request: Request, next: Next) -> Response {
    let (method, path) = (request.method().clone(), request.uri().path().to_string());
    if !is_logged(&method, &path) {
        return next.run(request).await;
    }
    let ip = request.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip().to_string()).unwrap_or_default();
    NOTE.scope(RefCell::new(Note { ip: ip.clone(), ..Note::default() }), async move {
        let response = next.run(request).await;
        let note = NOTE.with(|n| n.borrow().clone());
        if !note.username.is_empty() {
            let status = i64::from(response.status().as_u16());
            // The change is made already; without its entry it is still answered.
            if let Err(error) = store(&note, method.as_str(), &path, status, &ip).await {
                eprintln!("action log: {}", error.1);
            }
        }
        response
    })
    .await
}

async fn store(note: &Note, method: &str, path: &str, status: i64, ip: &str) -> ApiResult<()> {
    sqlx::query(
        "INSERT INTO admin_log (username, method, path, resource, status, succeeded, ip) VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(&note.username)
    .bind(method)
    .bind(path.chars().take(300).collect::<String>())
    .bind(&note.resource)
    .bind(status)
    .bind(i64::from(status < 400 && !note.failed))
    .bind(ip)
    .execute(pool()?)
    .await?;
    Ok(())
}

/// Moves old entries into a CSV for each month.
pub async fn archive() -> ApiResult<()> {
    type Row = (i64, String, String, String, String, String, i64, String);
    loop {
        let mut tx = pool()?.begin().await?;
        let rows: Vec<Row> = sqlx::query_as(
            "WITH old AS (DELETE FROM admin_log WHERE id IN (SELECT id FROM admin_log WHERE created_at < unixepoch() - $1 \
             ORDER BY id LIMIT 5000 FOR UPDATE SKIP LOCKED) RETURNING *) \
             SELECT id, to_char(to_timestamp(created_at) AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS'), username, method, path, \
             resource, status, ip FROM old ORDER BY id",
        )
        .bind(KEEP_SECONDS)
        .fetch_all(&mut *tx)
        .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let mut months = std::collections::BTreeMap::<String, (i64, String)>::new();
        for (id, time, username, method, path, resource, status, ip) in rows {
            let month = months.entry(time[..7].to_string()).or_default();
            month.0 += 1;
            month.1.push_str(&csv::line(&[id.to_string(), time, username, method, path, resource, status.to_string(), ip]));
        }
        for (month, (entries, lines)) in months {
            sqlx::query(
                "INSERT INTO admin_log_archives (month, entries, content) VALUES ($1, $2, $3 || $4) ON CONFLICT (month) DO UPDATE \
                 SET entries = admin_log_archives.entries + excluded.entries, content = admin_log_archives.content || $4",
            )
            .bind(month)
            .bind(entries)
            .bind(csv::line(&["id", "time_utc", "username", "method", "path", "resource", "status", "ip"]))
            .bind(lines)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
    }
}
