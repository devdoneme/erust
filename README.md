# erust

Port of the Magento Open Source core to Rust, on [Larust](https://larust.dev)
(a Laravel-style framework, pre-1.0, pinned to 0.23.0).

**This is a first slice, not a full Magento port.**

## Run

    cp .env.example .env        # then set ADMIN_TOKEN (openssl rand -hex 32)
    cargo run -- migrate
    cargo run -- db:seed
    cargo run                   # http://127.0.0.1:34187
    cargo test

## API (under `/rest`)

| Method | Path | Auth |
|---|---|---|
| GET | `/V1/products`, `/V1/products/{sku}`, `/V1/categories` | none |
| POST | `/V1/products` | admin bearer token |
| POST | `/V1/guest-carts` | none |
| GET, POST | `/V1/guest-carts/{cartId}/items` | cart id |
| GET | `/V1/guest-carts/{cartId}/totals` | cart id |
| POST | `/V1/guest-carts/{cartId}/shipping-information` | cart id |
| PUT | `/V1/guest-carts/{cartId}/order` | cart id |
| GET | `/V1/orders/{id}` | admin bearer token |
| PUT, DELETE | `/V1/guest-carts/{cartId}/coupons/{code}`, `.../coupons` | cart id |
| POST | `/V1/customers`, `/V1/integration/customer/token` | none |
| GET | `/V1/customers/me` | customer token |
| POST, GET, PUT, DELETE | `/V1/carts/mine/...` (items, totals, coupons, shipping, order) | customer token |
| POST | `/V1/order/{id}/invoice`, `/V1/order/{id}/ship`, `/V1/orders/{id}/cancel`, `/V1/order/{id}/refund` | admin bearer token |
| PUT, DELETE | `/V1/guest-carts/{cartId}/items/{itemId}` | cart id |
| POST; GET | `/V1/guest-carts/{cartId}/estimate-shipping-methods`; `.../shipping-methods`, `.../payment-methods` | cart id |
| GET, POST | `/V1/customerGroups/search`, `/V1/customerGroups`; PUT `/V1/customers/{id}/group` | admin bearer token |
| POST | `/V1/products/tier-prices`, `...-information`, `...-delete` | admin bearer token |
| GET, PUT | `/V1/shipping/tablerates` (replaces the table) | admin bearer token |
| GET | `/V1/invoices/{id}`, `/V1/shipment/{id}`, `/V1/creditmemo/{id}` | admin bearer token |
| POST; GET, POST, DELETE | `/V1/categories`; `/V1/categories/{id}/products[/{sku}]` | admin bearer token |
| POST, GET, PUT, DELETE | `/V1/salesRules[/{id}]`, `/V1/catalogRules[/{id}]` | admin bearer token |

`invoice`, `ship` and `refund` take `{"items": [{"order_item_id": 1, "qty": 1}]}`
and return the new document's id; without `items` they handle everything left.
A refund includes all remaining shipping unless `arguments.shipping_amount` says
otherwise (Magento's default too); adjustments are refused.

## Price rules

    POST /rest/V1/catalogRules
    {"rule": {"name": "Gear -10%", "simple_action": "by_percent", "discount_amount": 10,
              "category_ids": [3], "from_date": "2027-01-01"}}

Both kinds take `skus`, `category_ids` (subcategories included), `from_date`,
`to_date`, `customer_group_ids`, `sort_order`, `stop_rules_processing`. Dates are UTC.

- Catalog rules: `by_percent`, `by_fixed`, `to_percent`, `to_fixed`. Prices are
  indexed when a rule, product or category link is saved, and hourly by
  `schedule:work`. Without `schedule:work` (or `indexer:reindex`) running at
  least daily, rule prices lapse to the regular price after a day.
- Cart rules: `by_percent`, `by_fixed`, `cart_fixed`, `buy_x_get_y`
  (`discount_step` is X), plus `coupon_code`, `min_subtotal`, `discount_qty`,
  `uses_per_coupon`, `uses_per_customer`.
- Special prices are the `special_price`, `special_from_date` and
  `special_to_date` custom attributes. The lowest price wins.
- Tier prices depend on quantity and customer group, in the cart only. Product
  pages and lists always show the price for visitors who are not signed in.

## Websites, stores and currencies

A website has store groups, and a group has store views. A request's store view
is, in this order: the code in the REST path (`/rest/{code}/V1/...`) or the
GraphQL `Store` header, the `store` cookie set at `/store`, a store whose
`web/unsecure/base_url` has the request's host, then the default.
The `Content-Currency` header or the `currency` cookie picks a currency.

| Method | Path (admin bearer token, except `/V1/directory/currency`) |
|---|---|
| GET | `/V1/store/websites`, `storeGroups`, `storeViews`, `storeConfigs` (under `/V1/store/`) |
| POST | `/V1/store/websites`, `/V1/store/storeGroups`, `/V1/store/storeViews` |
| PUT | `/V1/store/storeGroups/{id}`, `/V1/store/storeViews/{id}` |
| GET, PUT | `/V1/config`: `{"scope": "stores", "scope_id": 2, "path": "...", "value": "..."}`; `null` removes it |
| GET | `/V1/directory/currency` |
| PUT | `/V1/directory/currency/rates`: `{"rates": [{"currency_to": "JPY", "rate": 150}]}` |
| POST, DELETE | `/V1/products/{sku}/websites[/{websiteId}]` |
| PUT | `/V1/categories/{id}` |
| DELETE | `/rest/{code}/V1/products/{sku}/store-values` (use the defaults again) |

- Writes without a store code, or with `all`, change the shared values. With a
  code they change that view's product name and status, category name and
  status, or CMS page. `/rest/all` needs an admin token.
- Settings: `currency/options/base|default|allow`, `catalog/price/scope` (1 =
  prices per website), `general/locale/code`, `general/store_information/name`,
  `web/unsecure/base_url`, `carriers/{code}/active`, `payment/{code}/active`,
  `carriers/flatrate/price`, `carriers/freeshipping/free_shipping_subtotal`.
  Anything else is refused. The base currency and price scope are global.
- Changing the base currency does not convert stored prices.
- A currency needs a rate and must be the default or in `allow`.
- Prices are stored in the base currency. Orders, invoices and refunds keep both
  amounts and the rate: `grand_total` is what the shopper paid, `base_grand_total`
  the same in the base currency. A refund's `shipping_amount` input is in base.
- Price rules take `website_ids`; without it they apply everywhere.
- A cart belongs to one website; accounts are shared by all.
- With OpenSearch, run `cargo run -- indexer:reindex` after this upgrade.

## GraphQL

`POST /graphql`, with Magento's names unless noted:

- Queries: `products(search | filter, sort, pageSize, currentPage)` (filter by
  `sku`, `category_id`, `price`), `categoryList`, `cart`, `customerCart`, `customer`.
- Mutations: `createEmptyCart`, `addSimpleProductsToCart`, `updateCartItems`,
  `removeItemFromCart`, `applyCouponToCart`, `removeCouponFromCart`,
  `placeOrder`, `createCustomerV2`, `generateCustomerToken`.
- Not as in Magento: `setShippingInformationOnCart` replaces the separate email,
  address and method mutations, `placeOrder` takes the payment method, and a
  customer's cart always has the id `mine` (send the customer token).

## Shipping and payment methods

`SHIPPING_METHODS` (default `flatrate`): `flatrate`, `freeshipping` (from
`FREE_SHIPPING_CENTS`), `tablerate` (by order value, country and postcode).
`PAYMENT_METHODS` (default `checkmo`): `checkmo`, `banktransfer`,
`cashondelivery`, `purchaseorder`; `free` appears by itself for a zero total.
All are offline: no payment gateway or carrier is contacted. When a cart stops
qualifying for its shipping method, ordering is refused until another is chosen.

## Reading an existing Magento database

Set `MAGENTO_DATABASE_URL` (use a database user with SELECT only), then
`GET /rest/V1/magento/products[/{sku}]` or `/magento/categories` (`?store_id=0`) with the admin token.
Open Source schema only; no table prefix. The other routes still use SQLite.

With `MAGENTO_ALLOW_WRITES=1` and a user that may write,
`PUT /rest/V1/magento/products/{sku}?store_id=0` changes `name`, `price`,
`status` and `visibility` of an existing product. This writes EAV rows directly:
Magento's observers, URL rewrites, "Update on Save" indexers and caches do not
run, so reindex and flush Magento afterwards. Try it on a copy first.

To run its test against a throwaway MariaDB loaded with
`tests/fixtures/magento_catalog.sql`:

    ERUST_MAGENTO_TEST_URL=mysql://root:pw@127.0.0.1:33999/magento cargo test

Without that variable the test is skipped.

## Differences from Magento

- Flat tables, not EAV; a new database schema (an existing Magento DB is only readable, see above).
- SQLite only for now (cart ids use `randomblob`).
- Simple and configurable products, one stock source, integer quantities.
  Configurable options use attribute codes as `option_id` (Magento uses
  numeric ids). Set variant attributes with `custom_attributes`.
- Bundles have no optional selections; the price is computed in the cart, while
  the catalog shows the stored price. Components are added at
  `POST /rest/V1/bundle-products/{sku}/components` (not Magento's path).
- Product search supports `sku eq`, `name like`, `price gteq/lteq`, one filter
  per group.
- Offline shipping and payment methods only; tax is one rate per country (`tax_rates` table, empty by default). Price rules have no nested conditions.
- A static `ADMIN_TOKEN` also works (full access). Create accounts with
  `ADMIN_PASSWORD=... cargo run -- admin:create <name> [resource,resource]`.
- Response bodies carry a subset of Magento's fields.

## Not ported

| Magento module | Status |
|---|---|
| Catalog, Quote, Sales, Checkout | partial (above) |
| Customer | partial: register, token, me, own cart, groups |
| Tier prices | partial: fixed and percentage, per group; not for bundles |
| OfflineShipping, OfflinePayments | partial (above) |
| Payment gateways, carrier integrations | not started |
| Store, Directory (currencies) | partial (above); no rate import, order numbers or reviews per store, or per-view values of other attributes; page texts are not translated |
| Admin users and ACL | partial: accounts, tokens, per-endpoint resources |
| Configurable products | partial: links and option selection |
| Bundle products | partial: dynamic price, fixed components |
| EAV writes | partial: four product attributes, opt-in (above) |
| SalesRule | partial: four actions, coupons, usage limits (seeded `H20`) |
| Tax | partial: one rate per country |
| CatalogRule | partial: four actions, SKU and category conditions |
| Invoice, Shipment | partial: per item, tracking numbers; no PDF or email |
| Creditmemo | partial: per item, offline; no adjustments |
| Cron | partial: expired tokens, idle carts (`cargo run -- schedule:work`) |
| Search | partial: SQLite full-text index, updated on save (`/V1/search`, GraphQL) |
| OpenSearch | partial: product search, `cargo run -- indexer:reindex`, FTS fallback |
| CMS pages | partial: plain text, `/V1/cmsPage`, `/page/{identifier}` |
| Review, Wishlist, Newsletter | partial: API only, erust paths |
| Address book, password reset | partial: API only |
| Transactional email | partial: order confirmation, password reset (`cargo run -- queue:work`) |
| Other indexers | partial: catalog rule prices; category products is a live view |
| GraphQL | partial (above) |
| Storefront | partial: catalog, search, product, cart, checkout pages |
| Admin UI | partial: `/admin/login`, orders, products |
| Customer account pages | partial: register, sign-in, order history |
| Themes | partial: `THEME=default\|dark` swaps the stylesheet; no template overrides |
| Module/plugin system | partial: compiled-in hooks enabled by `MODULES` (`app/Modules/`) |
| Cache | partial: TTL cache for Magento reads (`MAGENTO_CACHE_SECONDS`, `/V1/cache/flush`) |
| Reading a Magento MySQL database | products and categories |
| Third-party and custom `app/code` modules | not started |
