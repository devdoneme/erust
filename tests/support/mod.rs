//! Every test gets a PostgreSQL database of its own, `erust_test_{name}`,
//! made again on each run. `docker compose up -d postgres` provides the server;
//! DB_HOST, DB_PORT, DB_USERNAME and DB_PASSWORD choose another one.
use larust_support::orm::sqlx::{self, AnyConnection, Connection};

pub async fn database(name: &str) {
    let set = |key: &str, default: &str| {
        let value = std::env::var(key).unwrap_or_else(|_| default.into());
        std::env::set_var(key, &value);
        value
    };
    std::env::set_var("DB_CONNECTION", "pgsql");
    let (host, port) = (set("DB_HOST", "127.0.0.1"), set("DB_PORT", "55432"));
    let (user, password) = (set("DB_USERNAME", "erust"), set("DB_PASSWORD", "erust"));
    sqlx::any::install_default_drivers();
    let mut server = AnyConnection::connect(&format!("postgres://{user}:{password}@{host}:{port}/postgres"))
        .await
        .expect("PostgreSQL is not running: docker compose up -d postgres");
    let database = format!("erust_test_{name}");
    for statement in [format!("DROP DATABASE IF EXISTS {database} WITH (FORCE)"), format!("CREATE DATABASE {database}")] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(statement)).execute(&mut server).await.unwrap();
    }
    std::env::set_var("DB_DATABASE", database);
}

/// The shop's pages speak the theme's own language unless told otherwise.
#[allow(dead_code)]
pub async fn english() {
    larust_support::orm::sqlx::query(
        "INSERT INTO core_config_data (scope, scope_id, path, value) VALUES ('default', 0, 'general/locale/code', 'en_US')",
    )
    .execute(larust_support::orm::pool().unwrap())
    .await
    .unwrap();
}
