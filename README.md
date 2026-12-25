# erust

Port of the Magento Open Source core to Rust, on [Larust](https://larust.dev)
(a Laravel-style framework, pre-1.0, pinned to 0.23.0).

**This is a first slice, not a full Magento port.**

## Run

    docker compose up -d        # PostgreSQL 16, Redis, Meilisearch, on ports of their own
    cp .env.example .env        # then set ADMIN_TOKEN (openssl rand -hex 32)
    cargo run -- migrate
    cargo run -- db:seed
    cargo run                   # http://127.0.0.1:34187
    cargo test                  # needs PostgreSQL; the next line also runs what needs the others
    ERUST_REDIS_TEST_URL=redis://127.0.0.1:56379 ERUST_MEILISEARCH_TEST_URL=http://127.0.0.1:57700 cargo test

In the background, as needed: `schedule:work` (hourly and minutely jobs),
`queue:work` (mail), `inventory:work` (marketplaces and expired holds).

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
| POST; GET; DELETE | `/V1/cmsBlock`; `/V1/cmsBlock/{identifier}`; `/V1/cmsBlock/{id}` | admin, GET none |
| GET, POST[, DELETE] | `/V1/variables`, `/V1/urlRewrites[/{id}]`, `/V1/agreements[/{id}]` (no GET) | admin bearer token |
| GET | `/V1/carts/licence`, `/V1/directory/countries[/{id}]`, `/V1/products/{sku}/links/{type}` | none |
| POST; DELETE | `/V1/products/{sku}/links`; `.../links/{type}/{linkedSku}` | admin bearer token |
| POST | `/V1/guest-carts/{cartId}/grouped-items`, `/V1/carts/mine/grouped-items`: `{"sku": "SET", "qty": {"24-MB01": 2}}` | cart id / customer |
| GET, POST | `.../gift-message`, POST `.../gift-message/{itemId}` under both cart paths | cart id / customer |
| POST; GET; PUT, DELETE | `/V1/compareLists`; `/V1/compareLists/{id or mine}`; `.../{sku}` | list id / customer |
| PUT, DELETE | `/V1/products/{sku}/alerts/{price or stock}`; POST `/V1/products/{sku}/send-friend` | customer token |
| POST; GET | `/V1/contact`; `/V1/contact/messages` | none; admin |
| GET | `/V1/orders?status=&customer_email=&from=&to=`, `/V1/orders/{id}/statuses`, `.../gift-messages` | admin bearer token |
| POST | `/V1/orders/{id}/hold`, `.../unhold`; GET, POST `.../comments` | admin bearer token |
| GET | `/V1/reports/sales`, `/V1/reports/bestsellers` (`?from=&to=`), `/V1/stockItems/lowStock?qty=` | admin bearer token |
| GET; POST | `/V1/export/products`; `/V1/import/products` (CSV body, all rows or none) | admin bearer token |

`invoice`, `ship` and `refund` take `{"items": [{"order_item_id": 1, "qty": 1}]}`
and return the new document's id; without `items` they handle everything left.
A refund includes all remaining shipping unless `arguments.shipping_amount` says
otherwise (Magento's default too). `arguments.adjustment_positive` gives extra
money back, up to what was paid, and `adjustment_negative` keeps a fee, both in
the base currency; items listed with `qty` 0 only refund the adjustment.
With `"notify": true` the customer gets a mail; `POST /V1/invoices/{id}/emails`,
`/V1/shipment/{id}/emails` and `/V1/creditmemo/{id}/emails` send it again.
`sales_email/{invoice|shipment|creditmemo}/enabled` = 0 turns a kind off.

## Catalog without EAV (`/api/v1`)

Attributes are JSONB on the product, described by a JSON Schema (draft 7) on
its category. A new line of business is one `POST /api/v1/categories` or one
`INSERT INTO categories`: no migration and no deployment.

    POST /api/v1/categories
    {"name": "T-shirts", "attribute_schema": {"required": ["material", "size"],
      "properties": {"material": {"type": "string"}, "size": {"enum": ["S", "M", "L"]}}}}
    POST /api/v1/products
    {"category_id": 4, "name": "Basic Tee", "status": "active", "specs": {"material": "cotton"},
     "variants": [{"sku": "TEE-S", "barcode": "893...", "base_price": 10, "qty": 5, "variant_options": {"size": "S"}}]}

| Method | Path under `/api/v1` | Auth |
|---|---|---|
| GET | `/products?q=&filter[specs.material]=cotton,linen&filter[options.size]=S&facets=options.size&min_price=&max_price=&sort=price:asc&page=&page_size=` | none |
| POST; GET, PUT | `/products`; `/products/{id}` | admin bearer token |
| POST, PUT; GET | `/categories[/{id}]`; `/categories/{id}` | admin; none |

- `specs` and `variant_options` are checked together against the schema. A
  refused product changes nothing. A new schema applies when a product is next saved.
- Both levels are rows of `products`: the general product is a `configurable`
  one, its variants are the simple products linked to it, and with one variant
  and no options both are the same row. So the Magento API, the storefront,
  carts and POS see the same products; `custom_attributes` reads and writes the
  same attributes and follows the same schema.
- `MEILISEARCH_URL` turns on Meilisearch (then run `catalog:reindex` once).
  Changes wait in `catalog_index_queue` and are sent on save and every minute
  by `schedule:work`. When it does not answer, PostgreSQL searches, without facets.
- `cargo test --test catalog_speed_test -- --ignored --nocapture` measures
  filters on 100,000 SKUs with 15 attributes each.

## Stock and marketplaces (`/api/v1`)

`inventory_levels` has, per product and place, what is `on_hand`, `committed` to
orders not shipped, `reserved` by carts and kept as `safety_stock`. Shops can
sell `on_hand - committed - reserved`, online channels that less the safety
stock. Online channels sell from the place `web`. `inventory_ledger` has every
change of `on_hand`.

- Choosing how to ship holds a cart's goods for 15 minutes; ordering commits
  them; shipping takes them off `on_hand`. A sale in a shop does so at once.
- `qty` in product forms and CSV files is what can still be sold online.
  Counting goods sets `on_hand`, goods set aside included.

Marketplaces are modules, one file each in `app/Modules/channels/`. To use one:

1. Add it to `MODULES`, e.g. `MODULES=shopee,tiktok`, and fill in its settings
   from `.env.example`.
2. Enter `https://{host}/api/v1/channels/{shopee|tiktok|lazada}/webhook` there.
3. Link each SKU: `POST /api/v1/channels/listings` `{"sku": "TEE-S", "channel":
   "shopee", "external_item_id": "1", "external_sku_id": "2", "channel_price": 150000}`.
   Without `channel_price` the price there is left alone.
4. Keep `cargo run -- inventory:work` running.

| Method | Path under `/api/v1` |
|---|---|
| POST | `/channels/{channel}/webhook` (authorized by its signature) |
| GET, POST; GET | `/channels/listings`; `/channels/orders` (`Erust_Channels::channels`) |
| GET; GET; PUT | `/inventory/alerts`; `/inventory/levels/{sku}`; `.../safety-stock` (`Erust_Pos::stock`) |

- `demo/start.sh` shows all this with three imitated marketplaces, on a
  database of its own: http://localhost:34191. Its admin account is in the script.
- **Not yet tried with the real marketplaces**, only with a local imitation.
  Try a sandbox shop first.
- A message only says that an order changed; the order itself is then fetched.
  It takes from the stock but does not become a sales order here: packing,
  shipping and returns are done at the marketplace.
- Stock is sent about 1.5 seconds after a change, all changes in that time as
  one number. What fails is tried again, then every ten minutes; the listing
  shows `last_error`.
- When marketplaces sell more than there is, the order is still recorded, an
  `OVERSOLD_ALERT` is raised, and goods that arrive go to it first.
- Messages a marketplace never delivered are not looked for.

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
| PUT, DELETE | `/V1/store/websites/{id}`: `{"website": {"name", "sort_order", "default_group_id", "is_default"}}` |
| DELETE | `/V1/store/storeGroups/{id}`, `/V1/store/storeViews/{id}`: empty ones, and store views nobody used |
| PUT | `/V1/store/storeGroups/{id}`, `/V1/store/storeViews/{id}` |
| GET, PUT | `/V1/config`: `{"scope": "stores", "scope_id": 2, "path": "...", "value": "..."}`; `null` removes it |
| GET | `/V1/directory/currency` |
| GET, PUT | `/V1/directory/currency/rates`: `{"rates": [{"currency_to": "JPY", "rate": 150}]}` |
| POST, DELETE | `/V1/products/{sku}/websites[/{websiteId}]` |
| PUT | `/V1/categories/{id}` |
| DELETE | `/rest/{code}/V1/products/{sku}/store-values` (use the defaults again) |

- Writes without a store code, or with `all`, change the shared values. With a
  code they change that view's product name and status, category name and
  status, or CMS page. `/rest/all` needs an admin token.
- Settings: `currency/options/base|default|allow`, `catalog/price/scope` (1 =
  prices per website), `general/locale/code`, `general/store_information/name`,
  `web/unsecure/base_url`, `carriers/{code}/active`, `payment/{code}/...`,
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

## Product pictures

The files are in `storage/media` (`MEDIA_DIR`), which belongs in the backups. JPEG, PNG, WebP and GIF up to 10 MB are kept as sent and served from `/media/catalog/product/` for browsers to keep; the admin app makes large ones 1600 px wide before it sends them. The first picture is the main one. A variant without pictures shows its product's, and choosing a variant with its own shows that.

`/V1/products/{sku}/media` works as in Magento (base64), `/api/v1/products/{id}/images?name=` takes the file itself. CSV files have `base_image` and `additional_images` (names with commas between): pictures the shop has already, or files in `storage/exchange/images`, where the import screen puts them. Web addresses are not fetched.

## Taxes

One rate applies to a cart: that of the smallest place its address is in, a state before a postcode. Postcodes are `90210`, `902*` or `90001-90099`. States are known for the US, Canada, Australia, Brazil, India and Mexico (`config/regions.json`); elsewhere use postcodes. Once a country has a rate for a state, addresses there have to name one (`region` or `region_code`). A till is taxed where it stands: set its state and postcode under `/pos/manage`.

## Content, links and feeds

- `{{customVar code=...}}` in pages and blocks is replaced by the variable.
- URL rewrites only lead to local paths. `redirect_type` is 0 (serve the target
  under this address), 301 or 302.
- `/sitemap.xml`, `/robots.txt` and `/rss/new` use the store's
  `web/unsecure/base_url`, else `APP_URL`.
- Product alerts are mailed once, by `schedule:work` and `queue:work`.
- `checkout/options/enable_agreements` = 1 makes orders require every manual
  agreement (`paymentMethod.extension_attributes.agreement_ids`, or the GraphQL
  input's own `agreement_ids`). `sendfriend/email/enabled` = 1 allows send-friend.

## Virtual and downloadable products

- Neither is shipped. A cart with only these needs an address (for the tax) but
  no shipping method. Both have a stock quantity like simple products.
- Upload with `PUT /V1/downloadable-files/{name}` (raw body, up to 100 MB; kept
  in `storage/downloadable` or `DOWNLOADABLE_DIR`), then
  `POST /V1/products/{sku}/downloadable-links`
  `{"link": {"title": "PDF", "link_file": "book.pdf", "number_of_downloads": 3}}`,
  or `link_url` for a file elsewhere (its address is visible to buyers).
- Downloads work once invoiced and until refunded. Customers find them at
  `/account` and `GET /V1/customers/me/downloads`; guests only get the links in
  the invoice mail, so invoice with `"notify": true`.

## Point of sale

    ADMIN_PASSWORD=... cargo run -- admin:create mai Erust_Pos::sell

Cashiers sign in at `/admin/login` and work at `/pos`; `/pos/manage` has the
reports, stock and registers. Both are in Vietnamese and English (a button
switches; the browser's language decides at first). Resources, comma-separated:
`Erust_Pos::sell`, `::discount` (discounts by hand), `::stock` (receive, move
and count goods), `::manage` (registers, stock places, reports). `/pos/manage`
needs `::sell` as well.

Products to sell are found by a scan or by words, and narrowed down by category
(with those below it), what is in stock in that shop, price and the attributes of
the chosen category. A scanned barcode or SKU is found whatever is chosen. The
tab remembers the choice. `GET /V1/pos/products` takes `category`, `in_stock=1`,
`min`, `max`, `a_{attribute}`, `sort` and `page`; `GET /V1/pos/filters` lists what
there is to choose.

To set up a shop, open `/pos/manage`: add a stock place, add a register that
takes its goods from it, then receive or move goods there. A register on the
place `web` sells the web shop's own stock.

| Method | Path under `/V1/pos` |
|---|---|
| GET, POST; POST | `/registers`; `/registers/{id}/open` |
| GET | `/me`, `/products?register_id=&q=` (exact SKU or `barcode` attribute first), `/sessions/{id}`, `/sales/{orderId}` |
| POST | `/sessions/{id}/preview`, `/sales`, `/refunds`, `/cash`, `/close` |
| GET; POST | `/sales?register_id=&q=` (receipt, phone or email); `/customers?q=`, `/customers` |
| GET, POST; POST | `/registers/{id}/parked`; `/parked/{id}/take` |
| GET | `/sessions?register_id=`, `/report?from=&to=` |
| GET, POST; GET; GET, POST; POST | `/locations`; `/stock?q=`; `/stock/moves`; `/stock/counts` |

- A sale is an order that is invoiced and shipped at once, with the web shop's
  prices, cart rules and coupons. Tax follows the register's country.
- The web shop sells only from `web`. The CSV files, low-stock report and stock
  alerts are about what is left there.
- Goods taken back go to the shop that takes them back. A refund or cancellation
  in the office puts them back where they were sold.
- A discount by hand comes after all price rules, as a percentage or an amount.
- `request_id` identifies a sale or return: sending it again returns the first
  receipt instead of selling twice, and is refused if the content differs.
- Customers can be added with only a phone number; they get no mail. Their
  account has the address `{phone}@pos.invalid`.
- Report days and receipt times follow the register's `utc_offset_minutes`,
  which does not follow daylight saving time.
- Card and transfer payments are only recorded. No card terminal is contacted.
- Refunding a sale through `/V1/order/{id}/refund` does not touch the drawer.
- Receipts are not tax e-invoices.
- Not included: selling offline. After a lost connection the sale stays on the
  screen and can be sent again without selling twice.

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
`PAYMENT_METHODS` (default `checkmo`): Magento's offline methods `checkmo`,
`banktransfer`, `cashondelivery` and `purchaseorder`. With nothing to pay, only
`free` is offered.

Each has Magento's settings, under **Cấu hình** or `payment/{code}/...` in
`/V1/config`, also for a website or a store view: `active`, `title`,
`sort_order`, `allowspecific` with `specificcountry` (by the shipping address),
`min_order_total` and `max_order_total` (in the base currency), `instructions`
(`banktransfer`, `cashondelivery`), `payable_to` and `mailing_address`
(`checkmo`). What the shopper has to know is shown at checkout, after ordering,
in the mail and with the order, where it stays as it was that day. A new order
is `pending`; with `payment/free/order_status` = `processing`, orders with
nothing to pay are invoiced at once.

No payment gateway or carrier is contacted: PayPal and Braintree are not here. When a cart stops
qualifying for its shipping method, ordering is refused until another is chosen.

## Reading an existing Magento database

Set `MAGENTO_DATABASE_URL` (use a database user with SELECT only), then
`GET /rest/V1/magento/products[/{sku}]` or `/magento/categories` (`?store_id=0`) with the admin token.
Open Source schema only; no table prefix. The other routes use PostgreSQL.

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
- PostgreSQL 16 only. A `database.sqlite` of an earlier version is not imported.
- Simple and configurable products, integer quantities.
  Configurable options use attribute codes as `option_id` (Magento uses
  numeric ids). Set variant attributes with `custom_attributes`.
- Bundles have no optional selections; the price is computed in the cart, while
  the catalog shows the stored price. Components are added at
  `POST /rest/V1/bundle-products/{sku}/components` (not Magento's path).
- Product search supports `sku eq`, `name like`, `price gteq/lteq`, one filter
  per group.
- Offline shipping and payment methods only; one tax rate applies to an order (see Taxes). Price rules have no nested conditions.
- A static `ADMIN_TOKEN` also works (full access). Create accounts with
  `ADMIN_PASSWORD=... cargo run -- admin:create <name> [resource,resource]`.
- Response bodies carry a subset of Magento's fields.


## Admin app

`admin/` is a React app (Ant Design Pro) that erust serves at `/admin`. Build it once per release; the server itself needs no Node:

    cd admin && npm ci && npm run build      # into public/assets/admin

`npm run dev` serves it with live reload. Screens follow the account's ACL resources; `Magento_Theme::theme` opens the theme editor. The menu has Magento's groups; addresses from before still lead to their screens.

Each account chooses its own theme, colour and menu layout under *Tài khoản của tôi → Thiết lập giao diện* (`PUT /api/v1/admin/account/layout`).

Reviews, URL rewrites, pages, blocks, currency rates and the tree of websites, groups and store views have screens in the menus where Magento has them. They use `/api/v1/admin/reviews`, `/api/v1/admin/rewrites` and `/api/v1/admin/cms/{pages|blocks}`, which list drafts and the text as typed and change things by id; `store_id` 0 is every store view.

The same goes for invoices, shipments and credit memos (`/api/v1/admin/documents/{invoices|shipments|creditmemos}`), customer groups, newsletter subscribers, contact messages, checkout agreements and table rates. erust sends no newsletters: the subscribers can be exported. A group that a price rule names cannot be deleted; the customers of a deleted one go to group 1.

Table rates take a postcode, the start of one (`70*`) or `*`. The nearest place wins, then the highest order value reached. The CSV file is Magento's, except that Region/State is always `*`.

## Reports

`GET /api/v1/admin/reports/{name}?from=&to=&by=day|month|year`, with `/export` after the name for a CSV file:

- sales: `orders`, `tax`, `invoiced`, `shipping`, `refunds`, `coupons`
- products: `bestsellers`, `low-stock` (`qty=`), `downloads`
- customers: `customers`, `new-customers`
- marketing: `abandoned-carts`, `cart-products`, `subscribers`
- reviews: `reviews-products`, `reviews-customers`

They are counted when asked for, so there are no statistics to refresh. Days are UTC, amounts are in the base currency, and canceled orders do not count. Search terms and product views are not recorded and have no report.

## System menu

Under `/admin/system`, with `/api/v1/admin/system` behind it:

- Import and export of products, customers, stock and tax rates as CSV, with a check that saves nothing. All rows of a file or none. Tax files have Magento's columns.
- Import and export at set times, in `storage/exchange`. A file that was read is renamed. Needs `schedule:work`, which has to see the same folder as the server.
- Caches, indexes, and work in the background (`operations`). A server that stops in the middle leaves a failed entry, and nothing of an import.
- The action log: every change, sign-in and export through the admin's side of the API, also refused ones, with who, where and the address it came from. Behind a proxy that is the proxy's. What was sent is not kept. `schedule:work` moves entries older than 60 days into a CSV for each month.
- Notices about failed work, locked accounts and marketplace orders that could not be read.
- Events for marketplaces, the webhooks they send, and a report for support without keys or customers' data.

Search synonyms are under *Tiếp thị*. They work with PostgreSQL, Meilisearch and OpenSearch; Meilisearch has one index and gets those of all store views.

Adobe's own services (Commerce Services Connector, Admin UI SDK) and the Amasty extensions are left out.

## Accounts, roles and integrations

Under **Hệ thống**, `/admin/system/permissions` manages admin accounts and roles, `/admin/system/extensions/integrations` the keys of other systems. The resources to choose from are in `config/acl.json`. Changes ask for one's own password, nobody can give more access than they have, and one active account with all resources always remains. `admin:create <name> [resources]` still works from the command line.

An integration signs its requests with OAuth 1.0a (HMAC-SHA256), as with Magento, so existing clients work with new keys. With a callback URL, activating it posts the keys there, and it fetches its token from `/oauth/token/request` and `/oauth/token/access` within five minutes. The access token alone is accepted as a bearer token only with `oauth/consumer/enable_integration_as_bearer`. OAuth needs the secrets themselves, so they are in the `integrations` table as they are: protect the database and its backups.

**Two-factor sign-in** (Magento_TwoFactorAuth, authenticator apps only): each account turns it on under **Tài khoản của tôi**; the setting "Bắt buộc xác thực 2 lớp" (`twofactorauth/general/force`) makes everybody set it up at the next sign-in. It is off by default, unlike Magento. A code is good once, and wrong codes count towards the lockout. With it on, `POST /V1/integration/admin/token` and `/V1/tfa/provider/google/authenticate` need the code as `otp`. For a lost phone, another admin turns it off in the list of accounts, or `cargo run -- admin:reset-two-factor <name>` does. The secrets are in `admin_users` as they are, so protect backups of the database.

**Forgotten admin password**: `/admin/forgot` mails a link that works once, for two hours. It needs an email on the account; those made on the command line have none until it is entered.

**Captcha** (Magento_Captcha): pictures drawn by erust, on by default for forgotten passwords and after three failed sign-ins, in the shop and the admin; registration and contact can be added in the settings (`customer/captcha/*`, `admin/captcha/*`). There is no spoken version, and the REST API does not ask for it. Failures are also counted by address: behind a proxy that is the proxy's.

Not here yet: password expiry for admin accounts, and security keys, Duo and Authy as a second step.

## Themes

A theme is a folder in `themes/`. Changes to its files show within about a second, without building erust.

| In the folder | |
|---|---|
| `theme.json` | `title`, `version`, `parent`, `default_locale`, `settings` (groups of fields the shop owner may change), `defaults` (a child's own values), `pages` (their sections) |
| `layout.html`, `partials/`, `templates/` | [MiniJinja](https://docs.rs/minijinja) templates, one in `templates/` per page: home, category, search, product, compare, cart, checkout, success, signin, forgot, reset, account, order, addresses, wishlist, contact, page, store, subscribed, missing |
| `sections/{type}.html` + `.json` | A block for `pages`: its label, fields, and `data` (`products`, `related` or `categories`) |
| `locales/{lang}.json` | Texts for `t("cart.title")`; `errors` translates messages of the shop's rules, `*` stands for a part |
| `assets/` | Served at `/theme/{name}/...`; link them with `asset("theme.css")` |

Field types: `text`, `textarea`, `number`, `color`, `select`, `checkbox`, `url`, `image`, `category`, `list` (with `fields`).

To make one, start a child and copy in only the files to change; `themes/dark` changes nothing but colours:

    { "title": "Mine", "version": "1.0.0", "parent": "default" }

Styles are Tailwind CSS: `cd themes && npm ci && npm run build` writes `assets/theme.css` for each theme with a `src/theme.css` (needed only after using new classes).

Theme files are code: install only those you trust. In the admin, **Giao diện** edits a draft that only its preview shows, until it is published. The language is `general/locale/code`, else the theme's own.

## Not ported

| Magento module | Status |
|---|---|
| Catalog, Quote, Sales, Checkout | partial (above) |
| Customer | partial: register, token, me, own cart, groups |
| Tier prices | partial: fixed and percentage, per group; not for bundles |
| OfflinePayments, zero subtotal checkout | all methods and settings, except other statuses for new orders |
| OfflineShipping | partial (above) |
| Payment gateways, carrier integrations | not started |
| Store, Directory (currencies) | partial (above); no rate import, order numbers or reviews per store, or per-view values of other attributes; page texts are not translated |
| Admin users and ACL | partial: accounts, tokens, per-endpoint resources |
| Configurable products | partial: links and option selection |
| Bundle products | partial: dynamic price, fixed components |
| EAV writes | partial: four product attributes, opt-in (above) |
| SalesRule | partial: four actions, coupons, usage limits (seeded `H20`) |
| Tax | partial: rates by country, state and postcode (one applies, the most exact); no tax classes or prices with tax |
| CatalogRule | partial: four actions, SKU and category conditions |
| Invoice, Shipment | partial: per item, tracking numbers, email; no PDF |
| Creditmemo | partial: per item, offline, adjustments, email |
| Cron | partial: fixed tasks (`cargo run -- schedule:work`), failures become notices |
| Search | partial: synonyms, PostgreSQL full-text index, updated on save (`/V1/search`, GraphQL) |
| OpenSearch | partial: product search, `cargo run -- indexer:reindex`, PostgreSQL fallback |
| CMS pages, blocks, Variable | partial: plain text, variables; no widgets or page builder |
| UrlRewrite | partial: managed by hand; none are generated from names |
| Grouped products, product links | partial: REST and product page; links are not shown on pages |
| Compare list, ProductAlert, Contact | in the shop and the API |
| SendFriend | partial: API only |
| CheckoutAgreements, GiftMessage | partial: agreements at checkout and in the admin; one gift message for an order in the shop, for each item through the API |
| Sales order tools | partial: search, hold, comments |
| Reports | partial: no search terms or product views |
| ImportExport | partial: products (eight columns, with pictures), customers, stock, tax rates; no deleting by file |
| Sitemap, Robots, Rss | partial: generated on request, new products feed |
| Directory countries | partial: 40 countries, no regions |
| Downloadable and virtual products | partial: no separately priced links or file samples |
| Shopee, TikTok Shop, Lazada (erust's own) | stock, prices and orders (above); not yet tried with the real ones |
| Point of sale (erust's own) | registers, sessions, sales, returns, discounts, parked sales, customers, stock per shop, reports (above) |
| Inventory (MSI) | partial: places, reservations, safety stock (above); the web sells from one place |
| Captcha, TwoFactorAuth | partial: built-in pictures; authenticator apps only |
| Swatches, Weee, Msrp, Vault, Persistent, Multishipping, LoginAsCustomer, videos in the gallery, async/bulk REST API | not started |
| Adobe Commerce modules (Rma, Reward, GiftCard, Staging, ...) | not started |
| Review | partial: one rating of 1 to 5, by customers only, approval in the admin |
| Wishlist | partial: one list, no sharing; erust paths |
| Newsletter | partial: subscribers only, nothing is sent |
| Address book, password reset | in the shop and the API; one default address |
| Transactional email | partial: order confirmation, invoice, shipment, refund, password reset (`cargo run -- queue:work`) |
| Other indexers | partial: catalog rule prices, search words; category products is a live view |
| GraphQL | partial (above) |
| Storefront | partial: catalog, search, product, cart, checkout pages |
| Admin UI | `/admin`: orders, catalogue, stock, channels, promotions, customers, tills, themes, settings |
| Customer account pages | partial: orders, addresses, wish list, comparison, reviews, alerts; no changing of name, email or password while signed in |
| Themes | `themes/`: templates, sections, translations, child themes, editor with preview |
| Module/plugin system | partial: compiled-in hooks enabled by `MODULES` (`app/Modules/`) |
| Cache | partial: TTL cache for Magento reads (`MAGENTO_CACHE_SECONDS`, `/V1/cache/flush`) |
| Reading a Magento MySQL database | products and categories |
| Third-party and custom `app/code` modules | not started |
