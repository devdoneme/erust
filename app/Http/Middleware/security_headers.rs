//! Headers every response carries: no sniffing of types, no framing by other
//! sites (clickjacking), no leaking of the full address to other sites.
//! A handler that sets its own value keeps it.
use larust_http::axum::extract::Request;
use larust_http::axum::http::{header::HeaderName, HeaderValue};
use larust_http::axum::middleware::Next;
use larust_http::axum::response::Response;

/// Scripts only from this site, no inline ones: the pages keep their scripts in
/// files. Styles may be inline (the admin's component library sets them).
const POLICY: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
    img-src 'self' data: blob: https:; font-src 'self' data:; connect-src 'self'; \
    frame-ancestors 'self'; base-uri 'self'; form-action 'self'; object-src 'none'";

const HEADERS: [(&str, &str); 5] = [
    ("content-security-policy", POLICY),
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "SAMEORIGIN"),
    ("referrer-policy", "strict-origin-when-cross-origin"),
    ("permissions-policy", "camera=(), microphone=(), geolocation=(), payment=()"),
];

pub async fn layer(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    for (name, value) in HEADERS {
        let name = HeaderName::from_static(name);
        if !response.headers().contains_key(&name) {
            response.headers_mut().insert(name, HeaderValue::from_static(value));
        }
    }
    response
}
