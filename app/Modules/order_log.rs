//! Smallest example of an order observer.
use super::Module;

pub struct OrderLog;

impl Module for OrderLog {
    fn name(&self) -> &'static str {
        "order_log"
    }

    fn order_placed(&self, order_id: i64) {
        println!("order {order_id} placed");
    }
}
