//! Transactional mail. Messages are queued (`cargo run -- queue:work` delivers
//! them; `MAIL_DRIVER=log` prints them). A mail failure never fails the request.
use larust_support::mail::{mail, Mailable};

/// For HTML and XML text and attributes.
pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub struct OrderConfirmation {
    pub order_id: i64,
    /// With its currency symbol.
    pub grand_total: String,
    /// What the shop says about the payment; its own text, so escaped.
    pub payment: larust_support::serde_json::Value,
}

impl Mailable for OrderConfirmation {
    fn subject(&self) -> String {
        format!("Your order #{} confirmation", self.order_id)
    }

    fn html_body(&self) -> String {
        let mut body = format!("<p>Thank you for your order #{}.</p><p>Total: {}</p>", self.order_id, self.grand_total);
        for (name, label) in [("title", "Payment: "), ("payable_to", "Make the check payable to: "), ("mailing_address", "Send the check to: "), ("instructions", "")] {
            if let Some(text) = self.payment[name].as_str() {
                body.push_str(&format!("<p>{label}{}</p>", escape(text).replace('\n', "<br>")));
            }
        }
        body
    }
}

/// For customers and for admins.
pub struct PasswordReset {
    pub token: String,
    /// Where a new password is chosen.
    pub link: String,
    pub hours: i64,
}

impl Mailable for PasswordReset {
    fn subject(&self) -> String {
        "Reset your password".into()
    }

    fn html_body(&self) -> String {
        format!(
            "<p>Choose a new password here, within {} hours:</p><p><a href=\"{link}\">{link}</a></p>\
             <p>Your password reset token:</p><p><code>{}</code></p><p>If you did not ask for this, nothing has changed.</p>",
            self.hours,
            self.token,
            link = escape(&self.link),
        )
    }
}

/// A product alert or recommendation. The name is a shop's own text, so escaped.
pub struct ProductNotice {
    pub subject: &'static str,
    pub name: String,
    /// With its currency symbol.
    pub price: String,
}

impl Mailable for ProductNotice {
    fn subject(&self) -> String {
        self.subject.into()
    }

    fn html_body(&self) -> String {
        format!("<p>{}</p><p>{}</p>", escape(&self.name), self.price)
    }
}

/// The address of a customer who only gave a phone number. `.invalid` can
/// never be a real domain (RFC 2606).
pub fn placeholder(telephone: &str) -> String {
    format!("{telephone}{PLACEHOLDER}")
}

pub fn is_placeholder(email: &str) -> bool {
    email.to_ascii_lowercase().ends_with(PLACEHOLDER)
}

const PLACEHOLDER: &str = "@pos.invalid";

pub async fn send<M: Mailable>(to: &str, message: M) {
    if is_placeholder(to) {
        return;
    }
    if let Err(error) = mail().to(to).queue(message).await {
        eprintln!("mail not queued: {error}");
    }
}
