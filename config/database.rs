use larust_support::orm::{ConnectionConfig, DatabaseConnections, Driver};
use std::collections::HashMap;

pub fn config() -> DatabaseConnections {
    let mut connections = HashMap::new();

    connections.insert(
        "mysql".to_string(),
        ConnectionConfig {
            driver: Driver::MySql,
            host: larust_support::config_env::env_or("DB_HOST", "127.0.0.1"),
            port: larust_support::config_env::env_or("DB_PORT", "3306").parse::<u16>().unwrap_or(3306),
            database: larust_support::config_env::env_or("DB_DATABASE", "larust"),
            username: larust_support::config_env::env_or("DB_USERNAME", "root"),
            password: larust_support::config_env::env_or("DB_PASSWORD", ""),
            charset: larust_support::config_env::env_or("DB_CHARSET", "utf8mb4"),
        },
    );

    connections.insert(
        "mariadb".to_string(),
        ConnectionConfig {
            driver: Driver::MySql,
            host: larust_support::config_env::env_or("DB_HOST", "127.0.0.1"),
            port: larust_support::config_env::env_or("DB_PORT", "3306").parse::<u16>().unwrap_or(3306),
            database: larust_support::config_env::env_or("DB_DATABASE", "larust"),
            username: larust_support::config_env::env_or("DB_USERNAME", "root"),
            password: larust_support::config_env::env_or("DB_PASSWORD", ""),
            charset: larust_support::config_env::env_or("DB_CHARSET", "utf8mb4"),
        },
    );

    connections.insert(
        "pgsql".to_string(),
        ConnectionConfig {
            driver: Driver::Pgsql,
            host: larust_support::config_env::env_or("DB_HOST", "127.0.0.1"),
            port: larust_support::config_env::env_or("DB_PORT", "55432").parse::<u16>().unwrap_or(55432),
            database: larust_support::config_env::env_or("DB_DATABASE", "erust"),
            username: larust_support::config_env::env_or("DB_USERNAME", "erust"),
            password: larust_support::config_env::env_or("DB_PASSWORD", "erust"),
            charset: larust_support::config_env::env_or("DB_CHARSET", "utf8"),
        },
    );

    connections.insert(
        "sqlsrv".to_string(),
        ConnectionConfig {
            driver: Driver::Sqlsrv,
            host: larust_support::config_env::env_or("DB_HOST", "localhost"),
            port: larust_support::config_env::env_or("DB_PORT", "1433").parse::<u16>().unwrap_or(1433),
            database: larust_support::config_env::env_or("DB_DATABASE", "larust"),
            username: larust_support::config_env::env_or("DB_USERNAME", "root"),
            password: larust_support::config_env::env_or("DB_PASSWORD", ""),
            charset: larust_support::config_env::env_or("DB_CHARSET", "utf8"),
        },
    );

    DatabaseConnections {
        default: larust_support::config_env::env_or("DB_CONNECTION", "pgsql"),
        connections,
    }
}
