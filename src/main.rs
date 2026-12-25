use larust_http::Router;

#[tokio::main]
async fn main() -> Result<(), larust_core::AppError> {
    // Larust reads .env only when serving; the commands below need it too.
    // Real environment variables win.
    dotenvy::from_path(erust::paths().env()).ok();
    let command = std::env::args().nth(1);

    if command.as_deref() == Some("migrate") {
        erust::connect_database().await?;
        larust_support::orm::migrate(&erust::paths().migrations()).await?;
        return Ok(());
    }

    if command.as_deref() == Some("migrate:fresh") {
        erust::connect_database().await?;
        larust_support::orm::migrate_fresh(&erust::paths().migrations()).await?;
        if std::env::args().any(|arg| arg == "--seed") {
            erust::seeders::run().await?;
        }
        return Ok(());
    }

    if command.as_deref() == Some("db:seed") {
        erust::connect_database().await?;
        erust::seeders::run().await?;
        return Ok(());
    }

    // admin:create <username> [resources] - the password comes from
    // ADMIN_PASSWORD so it stays out of the process list and shell history.
    if command.as_deref() == Some("admin:create") {
        erust::connect_database().await?;
        let mut args = std::env::args().skip(2);
        let username = args.next().unwrap_or_default();
        let resources = args.next().unwrap_or_else(|| erust::services::admin::ALL.into());
        let password = std::env::var("ADMIN_PASSWORD").unwrap_or_default();
        if let Err(error) = erust::services::admin::save(&username, password, &resources).await {
            eprintln!("error: {}", error.1);
            std::process::exit(1);
        }
        println!("Admin {username} saved.");
        return Ok(());
    }

    // admin:reset-two-factor <username> - when nobody else can sign in.
    if command.as_deref() == Some("admin:reset-two-factor") {
        erust::connect_database().await?;
        let username = std::env::args().nth(2).unwrap_or_default();
        match erust::services::admin::reset_two_factor(&username).await {
            Ok(true) => println!("{username} signs in with the password alone now."),
            Ok(false) => {
                eprintln!("error: there is no admin {username:?}");
                std::process::exit(1);
            }
            Err(error) => {
                eprintln!("error: {}", error.1);
                std::process::exit(1);
            }
        }
        return Ok(());
    }

    if command.as_deref() == Some("indexer:reindex") {
        erust::connect_database().await?;
        if let Err(error) = erust::services::price_rules::reindex(None).await {
            eprintln!("error: {}", error.1);
            std::process::exit(1);
        }
        println!("Catalog rule prices indexed.");
        if !erust::services::opensearch::configured() {
            return Ok(());
        }
        match erust::services::opensearch::reindex().await {
            Ok(total) => println!("{total} products indexed."),
            Err(error) => {
                eprintln!("error: {}", error.1);
                std::process::exit(1);
            }
        }
        return Ok(());
    }

    if command.as_deref() == Some("catalog:reindex") {
        erust::connect_database().await?;
        match erust::services::meili::reindex().await {
            Ok(total) => println!("{total} products sent to Meilisearch."),
            Err(error) => {
                eprintln!("error: {}", error.1);
                std::process::exit(1);
            }
        }
        return Ok(());
    }

    if command.as_deref() == Some("inventory:work") {
        erust::connect_database().await?;
        erust::modules::validate()?;
        if let Err(error) = erust::services::inventory_worker::run().await {
            eprintln!("error: {}", error.1);
            std::process::exit(1);
        }
        return Ok(());
    }

    if command.as_deref() == Some("queue:work") {
        erust::connect_database().await?;
        // MailJob is the framework's own job type for Mail::queue(...) -
        // registered by default so queued mail works out of the box;
        // remove this line if your app never calls .queue().
        let registry = larust_support::queue::JobRegistry::new()
            .register::<larust_support::mail::MailJob>();
        // Register your app's own Job types here, e.g.:
        // let registry = registry.register::<erust::jobs::MyJob>();
        return larust_support::queue::work(registry).await;
    }

    if command.as_deref() == Some("schedule:work") {
        erust::connect_database().await?;
        return larust_support::schedule::work(erust::routes::console::schedule()).await;
    }

    if command.as_deref() == Some("route:list") {
        let app = erust::application()?;
        let route = erust::router(&app);
        print_routes(&route);
        return Ok(());
    }

    if command.as_deref() == Some("command:list") {
        for info in erust::routes::console::commands().list() {
            println!("{:<24} {}", info.name, info.description);
        }
        return Ok(());
    }

    // Anything else typed after `xr` (or `cargo run --`) that isn't one of
    // the fixed subcommands above is looked up against your own
    // `routes/console.rs::commands()` registry - `xr make:command` scaffolds
    // a new one. A name matching neither is a loud, immediate error rather
    // than silently falling through to `serve()` below - a typo'd
    // subcommand accidentally starting the web server instead of failing
    // is exactly the kind of silent gap this framework avoids elsewhere.
    if let Some(name) = command.as_deref() {
        // App-defined commands often query models, so they need the same
        // database initialization the built-in database-backed commands do.
        erust::connect_database().await?;
        let args: Vec<String> = std::env::args().skip(2).collect();
        if erust::routes::console::commands()
            .dispatch(name, &args)
            .await?
        {
            return Ok(());
        }
        eprintln!("error: unknown command {name:?} (see `command:list`)");
        std::process::exit(1);
    }

    erust::serve().await
}

fn print_routes(route: &Router) {
    for info in route.routes() {
        println!(
            "{:<7} {:<24} {}",
            info.method,
            info.path,
            info.name.as_deref().unwrap_or("")
        );
    }
}
