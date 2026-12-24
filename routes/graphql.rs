// Magento serves GraphQL at `/graphql`, outside the REST prefix. No CSRF:
// nothing here authenticates by cookie.
use crate::controllers::graphql_controller;
use larust_http::Router;

pub fn routes() -> Router {
    Router::new()
        .post("/graphql", graphql_controller::handle)
        .middleware(larust_http::throttle::per_minute(600))
}
