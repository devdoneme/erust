// Home for schedule declarations and named CLI commands - `src/main.rs`
// calls `schedule()`/`commands()` and hands the result to
// `larust_support::schedule::work`/`CommandRegistry::dispatch`.
use larust_support::console::CommandRegistry;
use larust_support::schedule::Schedule;

pub fn schedule() -> Schedule {
    Schedule::new()
        // Sweeps expired cache rows and prunes old failed-job history -
        // see `larust_support::maintenance::clean`'s own doc comment for
        // exactly what this covers (session cleanup is already automatic
        // and doesn't need a scheduled entry of its own).
        .hourly(|| async { larust_support::maintenance::clean().await })
        .hourly(|| async { crate::services::cron::clean().await })
        .every_minute(|| async {
            crate::services::meili::flush().await;
            // Also without the inventory worker carts must not hold goods forever.
            if let Err(error) = crate::services::stock::expire_holds().await {
                eprintln!("holds not ended: {}", error.1);
            }
            Ok(())
        })
    // Add your own scheduled tasks here, e.g.:
    // .daily(|| async { ... Ok(()) })
}

pub fn commands() -> CommandRegistry {
    CommandRegistry::new()
    // Register your app's own Command types here, e.g.:
    // .register::<crate::commands::ReportPosts>()
}
