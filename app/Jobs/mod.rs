// Job types (`larust_support::queue::Job`) live here - register each
// with `main.rs`'s `queue:work` branch so `xr queue:work` can run it.
// See docs/ARCHITECTURE.md's "Events + Jobs/Queues" section.
//
// main.rs's queue:work branch already registers the framework-owned
// larust_support::mail::MailJob by default, so Mail::queue(...)
// (app/Mail/mod.rs) works out of the box - remove that line if your
// app never uses .queue().
