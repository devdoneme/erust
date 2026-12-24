#[path = "../config/mod.rs"]
pub mod config;
#[path = "../app/Http/Controllers/mod.rs"]
pub mod controllers;
#[path = "../app/Http/Middleware/mod.rs"]
pub mod middleware;
#[path = "../app/Mail/mod.rs"]
pub mod mail;
#[path = "../app/Jobs/mod.rs"]
pub mod jobs;
#[path = "../app/Events/mod.rs"]
pub mod events;
#[path = "../app/Console/Commands/mod.rs"]
pub mod commands;
#[path = "../app/Wire/mod.rs"]
pub mod wire_components;
#[path = "../app/Models/mod.rs"]
pub mod models;
#[path = "../app/Policies/mod.rs"]
pub mod policies;
#[path = "../app/Http/Requests/mod.rs"]
pub mod requests;
#[path = "../app/Services/mod.rs"]
pub mod services;
#[path = "../app/Modules/mod.rs"]
pub mod modules;
#[path = "../database/factories/mod.rs"]
pub mod factories;
#[path = "../database/seeders/mod.rs"]
pub mod seeders;
#[path = "../routes/mod.rs"]
pub mod routes;

/// This app's own root directory, independent of the process's current
/// working directory - `env!("CARGO_MANIFEST_DIR")` is a compile-time
/// constant Cargo sets per-*package*, so it resolves identically whether
/// read from this library target or from `main.rs`'s separate binary
/// target. Threading this through `.env`/migrations/database resolution
/// (below, and in `main.rs`'s own CLI dispatch) is what makes `cargo run
/// -p __CRATE__` from the *workspace* root behave identically to `cd`-ing
/// into this app's own directory first - `Application::new()`/a bare
/// relative `Path::new("database/migrations")` would each silently
/// resolve against the wrong directory otherwise.
///
/// `LARUST_APP_ROOT` (a real environment variable - never read from
/// `.env`, since `.env`'s own location is exactly what this decides)
/// overrides that compile-time default, the same `xr upgrade`/
/// `LARUST_CHECKOUT_ROOT` pattern: without it, a binary built on one
/// machine and *copied* elsewhere to actually run - rather than built
/// in place there, the way `xr deploy` does it - would still look for
/// `.env`/`storage/`/`database/` at the build machine's own path. Set
/// it (e.g. a systemd unit's own `Environment=LARUST_APP_ROOT=...`
/// line) for a minimal deployment that's nothing but the compiled
/// binary and an `.env` file next to wherever it's actually run from.
pub fn paths() -> larust_core::AppPaths {
    larust_core::AppPaths::new(larust_core::resolve_app_root(env!("CARGO_MANIFEST_DIR")))
}

pub async fn connect_database() -> Result<(), larust_core::AppError> {
    larust_support::orm::connect(&database_url()?).await
}

/// Resolves `config/database.rs`'s active connection to the URL
/// `larust_support::orm::connect()` needs - with one extra step
/// `ConnectionConfig::to_url()` itself can't do: a *relative* sqlite path
/// (`config/database.rs`'s own default, `database/database.sqlite`) needs
/// resolving against this app's own root ([`paths`]), not the process's
/// current working directory, so `xr dev`/`cargo run` behave identically
/// regardless of where they're invoked from. An absolute path or
/// `:memory:` is left untouched.
fn database_url() -> Result<String, larust_core::AppError> {
    let url = config::database::config().default_connection_url()?;
    let relative_sqlite_path = url
        .strip_prefix("sqlite://")
        .filter(|path| !path.starts_with('/') && !path.starts_with(":memory:"))
        .map(str::to_string);

    Ok(match relative_sqlite_path {
        Some(relative) => {
            let path = paths().join(relative);
            format!("sqlite:///{}", path.to_string_lossy().replace('\\', "/"))
        }
        None => url,
    })
}

/// The app's configured HTTP port (`APP_PORT`, default 34187) - reads the
/// raw `config/app.rs` JSON directly rather than `larust_core::config()`,
/// since the latter panics until `Application::new()`/`at_root()` has
/// run, and an embedded host needs this *before* it can call `serve()`
/// (typically on its own background thread) to know what URL to point
/// its webview at.
pub fn port() -> u16 {
    config::app::config()["app_port"]
        .as_u64()
        .and_then(|value| u16::try_from(value).ok())
        .unwrap_or(34187)
}

/// Loads config and registers error pages - the first half of `serve()`,
/// split out so `route:list` can build just enough to print the route
/// table without connecting the database or attaching sessions.
/// `at_root`, not `new()` - see [`paths`]'s own doc comment for why a
/// real binary should always prefer it. Resolves the root the identical
/// `LARUST_APP_ROOT`-overridable way `paths()` itself does - this is
/// the function that actually constructs the live, serving
/// `Application`, so it's exactly the one call site where getting this
/// wrong would silently defeat the whole point of that override.
pub fn application() -> Result<larust_core::Application, larust_core::AppError> {
    let app = larust_core::Application::at_root(
        larust_core::resolve_app_root(env!("CARGO_MANIFEST_DIR")),
        config::app::config,
    )?;
    // Renders once here, not per request - drop `resources/views/errors/
    // 404.blade.xr`/`500.blade.xr` into your own app to override either;
    // with no file there, this compiles to Larust's own built-in default.
    Ok(app.with_error_pages(larust_core::ErrorPages {
        not_found: larust_support::error_view!("404"),
        internal: larust_support::error_view!("500"),
    }))
}

/// The merged `web` + `api` route table - no sessions attached yet, since
/// `route:list` needs this much without a database. `.merge`, not
/// `.group` - keeps `routes::api`'s own middleware stack independent of
/// `routes::web`'s (CSRF among others); see `Router::merge`'s own doc
/// comment.
pub fn router(app: &larust_core::Application) -> larust_http::Router {
    larust_support::wire::components()
        // Register your app's own reactive components here, e.g.:
        // .register::<crate::wire_components::MyComponent>()
        .publish();

    routes::web::routes()
        .merge(&app.config().api_prefix, routes::api::routes())
        .merge("", routes::graphql::routes())
}

/// Connects the database, attaches sessions, and serves - the shared core
/// both `main.rs`'s default (no-subcommand) path and any embedded host
/// need. Does NOT handle the `migrate`/`db:*`/`queue:work`/`schedule:work`/
/// `route:list` CLI subcommands - those stay in `main.rs`, CLI-only.
pub async fn serve() -> Result<(), larust_core::AppError> {
    let app = application()?;
    modules::validate()?;
    services::methods::validate()?;
    connect_database().await?;
    let router = http(&app).await?;
    app.router(router).serve().await
}

/// Everything the server answers: routes, sessions, `public/` and the store
/// view of each request. Needs the database.
pub async fn http(app: &larust_core::Application) -> Result<larust_http::axum::Router, larust_core::AppError> {
    use larust_http::axum::{extract::Request, response::IntoResponse};
    let files = tower_http::services::ServeDir::new(paths().public()).not_found_service(tower::service_fn(
        |_: Request| async { Ok::<_, std::convert::Infallible>(larust_core::AppError::NotFound.into_response()) },
    ));
    let route = router(app)
        .with_sessions(larust_support::orm::pool()?, app.config().session_secure_cookie)
        .await?;
    // Larust's own `public/` fallback is never reached behind `wrap`.
    let router = route.into_axum_router().fallback_service(files);
    Ok(services::store::wrap(router, &app.config().api_prefix))
}
