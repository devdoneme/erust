//! A subset of Magento's storefront GraphQL. Carts go through the REST cart
//! handlers so both APIs enforce the same rules.
use std::sync::OnceLock;

use async_graphql::{
    Context, EmptySubscription, Enum, Error, InputObject, Object, Request, Response, Result, Schema,
    SimpleObject,
};
use larust_http::axum::extract::Path;
use larust_http::axum::http::HeaderMap;
use larust_http::axum::Json;
use larust_support::orm::{pool, sqlx};
use larust_support::serde_json::{self, json, Value};

use crate::controllers::{cart_controller as cart, catalog_controller as catalog, customer_controller as customer};
use crate::models::product::money;
use crate::models::{Category, Product};
use crate::services::store::{self, Store};
use crate::services::{currency, media, search, ApiError};

type ErustSchema = Schema<Query, Mutation, EmptySubscription>;

fn api_error(error: ApiError) -> Error {
    Error::new(error.1)
}

fn db_error(error: impl Into<ApiError>) -> Error {
    api_error(error.into())
}

#[derive(SimpleObject, Clone)]
#[graphql(rename_fields = "snake_case")]
struct Money {
    value: f64,
    currency: String,
}

/// A base amount in the shopper's currency.
async fn shown(cents: i64) -> Result<Money> {
    let store = store::current().await.map_err(api_error)?;
    Ok(Money { value: money(store.convert(cents)), currency: store.currency.clone() })
}

#[derive(SimpleObject)]
#[graphql(rename_fields = "snake_case")]
struct ProductImage {
    url: String,
    label: String,
}

impl ProductImage {
    async fn from((file, label): (String, String)) -> Result<Self> {
        let store = store::current().await.map_err(api_error)?;
        Ok(Self { url: media::full_url(&store, &file), label })
    }
}

struct ProductNode(Product);

#[Object(name = "Product", rename_fields = "snake_case")]
impl ProductNode {
    async fn sku(&self) -> &str {
        &self.0.sku
    }
    async fn name(&self) -> &str {
        &self.0.name
    }
    async fn price(&self) -> Result<Money> {
        shown(self.0.price_cents).await
    }
    async fn final_price(&self) -> Result<Money> {
        shown(self.0.final_cents).await
    }
    async fn type_id(&self) -> &str {
        &self.0.type_id
    }
    async fn stock_status(&self) -> &str {
        if self.0.qty > 0 { "IN_STOCK" } else { "OUT_OF_STOCK" }
    }
    async fn image(&self) -> Result<Option<ProductImage>> {
        let found = media::main(&[self.0.id]).await.map_err(api_error)?.remove(&self.0.id);
        Ok(match found {
            Some(picture) => Some(ProductImage::from(picture).await?),
            None => None,
        })
    }
    async fn media_gallery(&self) -> Result<Vec<ProductImage>> {
        let mut found = Vec::new();
        for picture in media::own(&[self.0.id]).await.map_err(api_error)?.remove(&self.0.id).unwrap_or_default() {
            found.push(ProductImage::from(picture).await?);
        }
        Ok(found)
    }
}

#[derive(SimpleObject)]
#[graphql(name = "Products", rename_fields = "snake_case")]
struct ProductPage {
    items: Vec<ProductNode>,
    total_count: i64,
}

#[derive(SimpleObject, Clone)]
#[graphql(rename_fields = "snake_case")]
struct CategoryTree {
    id: i64,
    name: String,
    children: Vec<CategoryTree>,
}

fn category_tree(node: &Category, all: &[Category], depth: u32) -> CategoryTree {
    CategoryTree {
        id: node.id,
        name: node.name.clone(),
        // The depth limit guards against a parent loop in bad data.
        children: all
            .iter()
            .filter(|c| depth < 8 && c.parent_id == Some(node.id) && c.is_active == 1)
            .map(|c| category_tree(c, all, depth + 1))
            .collect(),
    }
}

#[derive(SimpleObject)]
#[graphql(rename_fields = "snake_case")]
struct CartItemNode {
    /// Magento's `CartItemInterface.uid`; pass it as `cart_item_id`.
    id: i64,
    quantity: i64,
    sku: String,
    name: String,
}

#[derive(SimpleObject)]
#[graphql(rename_fields = "snake_case")]
struct CartPrices {
    subtotal: Money,
    discount: Money,
    shipping: Money,
    tax: Money,
    grand_total: Money,
}

#[derive(SimpleObject)]
#[graphql(rename_fields = "snake_case")]
struct Cart {
    id: String,
    items: Vec<CartItemNode>,
    prices: CartPrices,
}

/// The id given out for a signed-in customer's cart. The real one is never
/// sent, because `/guest-carts` accepts any cart id without a token.
const MINE: &str = "mine";

fn headers<'a>(ctx: &'a Context<'_>) -> Result<&'a HeaderMap> {
    ctx.data::<HeaderMap>()
}

/// Turns a client's cart id into the stored one.
async fn cart_id(ctx: &Context<'_>, id: &str) -> Result<String> {
    if id == MINE {
        return customer::my_cart(headers(ctx)?).await.map_err(api_error);
    }
    Ok(id.to_string())
}

/// `shown` is the id the client used.
async fn load_cart(ctx: &Context<'_>, shown: &str) -> Result<Cart> {
    let id = cart_id(ctx, shown).await?;
    let Json(items) = cart::items(Path(id.clone())).await.map_err(api_error)?;
    let Json(totals) = cart::totals(Path(id)).await.map_err(api_error)?;
    let text = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let amount = |key: &str| Money {
        value: totals[key].as_f64().unwrap_or_default(),
        currency: text(&totals["quote_currency_code"]),
    };
    Ok(Cart {
        id: shown.to_string(),
        items: items
            .as_array()
            .into_iter()
            .flatten()
            .map(|i| CartItemNode {
                id: i["item_id"].as_i64().unwrap_or_default(),
                quantity: i["qty"].as_i64().unwrap_or_default(),
                sku: text(&i["sku"]),
                name: text(&i["name"]),
            })
            .collect(),
        prices: CartPrices {
            subtotal: amount("subtotal"),
            discount: amount("discount_amount"),
            shipping: amount("shipping_amount"),
            tax: amount("tax_amount"),
            grand_total: amount("grand_total"),
        },
    })
}

/// Prices are what a visitor pays; a category includes its subcategories.
const FILTERED: &str = "SELECT p.id, p.sku, p.name, p.price_cents, p.status, p.type_id, p.qty, p.final_cents \
    FROM store_products p WHERE p.store_id = $1 AND p.status = 1 AND ($2 IS NULL OR p.sku = $3) \
    AND ($4 IS NULL OR p.id IN (SELECT product_id FROM category_product_index WHERE category_id = $5)) \
    AND ($6 IS NULL OR p.final_cents >= $7) AND ($8 IS NULL OR p.final_cents <= $9)";

#[derive(InputObject, Default)]
#[graphql(name = "ProductAttributeFilterInput", rename_fields = "snake_case")]
struct ProductFilter {
    sku: Option<EqualString>,
    category_id: Option<EqualId>,
    price: Option<PriceRange>,
}

#[derive(InputObject)]
struct EqualString {
    eq: String,
}

#[derive(InputObject)]
struct EqualId {
    eq: i64,
}

#[derive(InputObject, Default)]
struct PriceRange {
    from: Option<f64>,
    to: Option<f64>,
}

#[derive(Enum, Copy, Clone, Eq, PartialEq)]
enum SortEnum {
    Asc,
    Desc,
}

#[derive(InputObject)]
#[graphql(name = "ProductAttributeSortInput")]
struct ProductSort {
    price: Option<SortEnum>,
    name: Option<SortEnum>,
}

#[derive(SimpleObject)]
#[graphql(rename_fields = "snake_case")]
struct StoreConfig {
    id: i64,
    store_code: String,
    store_name: String,
    website_id: i64,
    website_code: String,
    root_category_id: i64,
    locale: String,
    base_currency_code: String,
    default_display_currency_code: String,
}

impl From<&Store> for StoreConfig {
    fn from(store: &Store) -> Self {
        Self {
            id: store.id,
            store_code: store.code.clone(),
            store_name: store.config("general/store_information/name").unwrap_or(&store.name).into(),
            website_id: store.website_id,
            website_code: store.website_code.clone(),
            root_category_id: store.root_category_id,
            locale: store.config("general/locale/code").unwrap_or("en_US").into(),
            base_currency_code: store.base.clone(),
            default_display_currency_code: store.default_currency.clone(),
        }
    }
}

#[derive(SimpleObject)]
#[graphql(rename_fields = "snake_case")]
struct ExchangeRate {
    currency_to: String,
    rate: f64,
}

#[derive(SimpleObject)]
#[graphql(name = "Currency", rename_fields = "snake_case")]
struct CurrencyNode {
    base_currency_code: String,
    base_currency_symbol: String,
    default_display_currency_code: String,
    default_display_currency_symbol: String,
    available_currency_codes: Vec<String>,
    exchange_rates: Vec<ExchangeRate>,
}

#[derive(SimpleObject)]
#[graphql(name = "CustomerOrder", rename_fields = "snake_case")]
struct OrderNode {
    number: String,
    status: String,
    grand_total: Money,
}

#[derive(SimpleObject)]
#[graphql(rename_fields = "snake_case")]
struct CustomerOrders {
    items: Vec<OrderNode>,
}

struct CustomerNode(Value);

impl CustomerNode {
    fn text(&self, key: &str) -> &str {
        self.0[key].as_str().unwrap_or_default()
    }
}

#[Object(name = "Customer", rename_fields = "snake_case", rename_args = "camelCase")]
impl CustomerNode {
    async fn email(&self) -> &str {
        self.text("email")
    }
    async fn firstname(&self) -> &str {
        self.text("firstname")
    }
    async fn lastname(&self) -> &str {
        self.text("lastname")
    }
    /// Newest first.
    async fn orders(
        &self,
        #[graphql(default = 20)] page_size: i64,
        #[graphql(default = 1)] current_page: i64,
    ) -> Result<CustomerOrders> {
        let size = page_size.clamp(1, 100);
        let rows: Vec<(i64, String, i64, String)> = sqlx::query_as(
            "SELECT entity_id, status, order_grand_total_cents, order_currency_code FROM sales_orders \
             WHERE customer_id = $1 ORDER BY entity_id DESC LIMIT $2 OFFSET $3",
        )
        .bind(self.0["id"].as_i64().unwrap_or_default())
        .bind(size)
        .bind((current_page.clamp(1, 1_000_000) - 1) * size)
        .fetch_all(pool().map_err(db_error)?)
        .await
        .map_err(db_error)?;
        Ok(CustomerOrders {
            items: rows
                .into_iter()
                .map(|(id, status, cents, currency)| OrderNode {
                    number: id.to_string(),
                    status,
                    grand_total: Money { value: money(cents), currency },
                })
                .collect(),
        })
    }
}

struct Query;

#[Object(rename_fields = "snake_case", rename_args = "snake_case")]
impl Query {
    async fn products(
        &self,
        search: Option<String>,
        filter: Option<ProductFilter>,
        sort: Option<ProductSort>,
        #[graphql(name = "pageSize", default = 20)] page_size: i64,
        #[graphql(name = "currentPage", default = 1)] current_page: i64,
    ) -> Result<ProductPage> {
        let page_size = page_size.clamp(1, 100);
        let offset = (current_page.clamp(1, 1_000_000) - 1) * page_size;
        if let Some(term) = search.filter(|t| !t.trim().is_empty()) {
            if filter.is_some() || sort.is_some() {
                return Err(Error::new("filter and sort cannot be combined with search."));
            }
            let (items, total_count) =
                search::products(&term, page_size, offset).await.map_err(api_error)?;
            return Ok(ProductPage { items: items.into_iter().map(ProductNode).collect(), total_count });
        }
        let f = filter.unwrap_or_default();
        let sku = f.sku.map(|v| v.eq);
        let category = f.category_id.map(|v| v.eq);
        let price = f.price.unwrap_or_default();
        let store = store::current().await.map_err(api_error)?;
        // The shopper filters in the currency they see.
        let bound = |v: Option<f64>| v.map(|v| store.to_base((v * 100.0).round() as i64));
        let (from, to) = (bound(price.from), bound(price.to));
        // The id last keeps pages stable when the sort key repeats.
        let order = match sort.map(|s| (s.price, s.name)) {
            None | Some((None, None)) => "id",
            Some((Some(SortEnum::Asc), None)) => "final_cents, id",
            Some((Some(SortEnum::Desc), None)) => "final_cents DESC, id",
            Some((None, Some(SortEnum::Asc))) => "name, id",
            Some((None, Some(SortEnum::Desc))) => "name DESC, id",
            Some(_) => return Err(Error::new("Sort by one field only.")),
        };
        // Only constants are interpolated; every value is bound.
        let page = format!("SELECT * FROM ({FILTERED}) ORDER BY {order} LIMIT $10 OFFSET $11");
        let items: Vec<Product> = sqlx::query_as(sqlx::AssertSqlSafe(page))
            .bind(store.id)
            .bind(&sku).bind(&sku)
            .bind(category).bind(category)
            .bind(from).bind(from)
            .bind(to).bind(to)
            .bind(page_size)
            .bind(offset)
            .fetch_all(pool().map_err(db_error)?)
            .await
            .map_err(db_error)?;
        let count = format!("SELECT COUNT(*) FROM ({FILTERED})");
        let (total_count,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(count))
            .bind(store.id)
            .bind(&sku).bind(&sku)
            .bind(category).bind(category)
            .bind(from).bind(from)
            .bind(to).bind(to)
            .fetch_one(pool().map_err(db_error)?)
            .await
            .map_err(db_error)?;
        Ok(ProductPage { items: items.into_iter().map(ProductNode).collect(), total_count })
    }

    #[graphql(name = "categoryList")]
    async fn category_list(&self) -> Result<Vec<CategoryTree>> {
        let (all, root) = catalog::category_rows().await.map_err(api_error)?;
        Ok(all
            .iter()
            .filter(|c| c.id == root && c.is_active == 1)
            .map(|c| category_tree(c, &all, 0))
            .collect())
    }

    /// The store view of the `Store` header, or the default one.
    #[graphql(name = "storeConfig")]
    async fn store_config(&self) -> Result<StoreConfig> {
        Ok(StoreConfig::from(&*store::current().await.map_err(api_error)?))
    }

    /// The active store views of the current website.
    #[graphql(name = "availableStores")]
    async fn available_stores(&self) -> Result<Vec<StoreConfig>> {
        let website = store::current().await.map_err(api_error)?.website_id;
        let codes: Vec<(String,)> = sqlx::query_as(
            "SELECT code FROM stores WHERE website_id = $1 AND is_active = 1 ORDER BY sort_order, id",
        )
        .bind(website)
        .fetch_all(pool().map_err(db_error)?)
        .await
        .map_err(db_error)?;
        let mut stores = Vec::with_capacity(codes.len());
        for (code,) in codes {
            stores.push(StoreConfig::from(&store::named(&code).await.map_err(api_error)?));
        }
        Ok(stores)
    }

    /// What may be sent in the `Content-Currency` header.
    async fn currency(&self) -> Result<CurrencyNode> {
        let store = store::current().await.map_err(api_error)?;
        Ok(CurrencyNode {
            base_currency_code: store.base.clone(),
            base_currency_symbol: currency::symbol(&store.base).into(),
            default_display_currency_code: store.default_currency.clone(),
            default_display_currency_symbol: currency::symbol(&store.default_currency).into(),
            available_currency_codes: store.available.keys().cloned().collect(),
            exchange_rates: store
                .available
                .iter()
                .map(|(code, rate)| ExchangeRate {
                    currency_to: code.clone(),
                    rate: *rate as f64 / currency::ONE as f64,
                })
                .collect(),
        })
    }

    async fn cart(&self, ctx: &Context<'_>, #[graphql(name = "cart_id")] cart_id: String) -> Result<Cart> {
        load_cart(ctx, &cart_id).await
    }

    /// Needs a customer token, like everything about a customer.
    async fn customer(&self, ctx: &Context<'_>) -> Result<CustomerNode> {
        let Json(me) = customer::me(headers(ctx)?.clone()).await.map_err(api_error)?;
        Ok(CustomerNode(me))
    }

    /// The customer's active cart, created when there is none.
    #[graphql(name = "customerCart")]
    async fn customer_cart(&self, ctx: &Context<'_>) -> Result<Cart> {
        let _ = customer::create_cart(headers(ctx)?.clone()).await.map_err(api_error)?;
        load_cart(ctx, MINE).await
    }
}

#[derive(InputObject)]
#[graphql(rename_fields = "snake_case")]
struct CartItemData {
    sku: String,
    quantity: i64,
}

#[derive(InputObject)]
struct CartItemInput {
    data: CartItemData,
}

#[derive(InputObject)]
#[graphql(rename_fields = "snake_case")]
struct AddSimpleProductsToCartInput {
    cart_id: String,
    cart_items: Vec<CartItemInput>,
}

/// Every cart mutation answers with the cart.
#[derive(SimpleObject)]
struct CartOutput {
    cart: Cart,
}

#[derive(InputObject)]
#[graphql(rename_fields = "snake_case")]
struct CartItemUpdate {
    cart_item_id: i64,
    quantity: i64,
}

#[derive(InputObject)]
#[graphql(rename_fields = "snake_case")]
struct UpdateCartItemsInput {
    cart_id: String,
    cart_items: Vec<CartItemUpdate>,
}

#[derive(InputObject)]
#[graphql(rename_fields = "snake_case")]
struct RemoveItemFromCartInput {
    cart_id: String,
    cart_item_id: i64,
}

#[derive(InputObject)]
#[graphql(rename_fields = "snake_case")]
struct ApplyCouponToCartInput {
    cart_id: String,
    coupon_code: String,
}

#[derive(InputObject)]
#[graphql(rename_fields = "snake_case")]
struct CartIdInput {
    cart_id: String,
}

#[derive(InputObject)]
#[graphql(rename_fields = "snake_case")]
struct AddressInput {
    firstname: String,
    lastname: String,
    street: Vec<String>,
    city: String,
    postcode: String,
    country_code: String,
    /// The code of the state, where a country has them.
    region: Option<String>,
    telephone: String,
}

/// Magento splits this over four mutations; erust stores address, email and
/// shipping method together, so it takes them together.
#[derive(InputObject)]
#[graphql(rename_fields = "snake_case")]
struct SetShippingInformationInput {
    cart_id: String,
    email: String,
    address: AddressInput,
    carrier_code: String,
    method_code: String,
}

#[derive(InputObject)]
#[graphql(rename_fields = "snake_case")]
struct PaymentMethodInput {
    code: String,
    purchase_order_number: Option<String>,
}

#[derive(InputObject)]
#[graphql(rename_fields = "snake_case")]
struct PlaceOrderInput {
    cart_id: String,
    payment_method: PaymentMethodInput,
    /// erust's own field: the checkout agreements the shopper accepted.
    #[graphql(default)]
    agreement_ids: Vec<i64>,
}

#[derive(SimpleObject)]
#[graphql(rename_fields = "snake_case")]
struct PlacedOrder {
    order_number: String,
}

#[derive(SimpleObject)]
struct PlaceOrderOutput {
    order: PlacedOrder,
}

#[derive(InputObject)]
struct CustomerCreateInput {
    email: String,
    firstname: String,
    lastname: String,
    password: String,
}

#[derive(SimpleObject)]
struct CustomerOutput {
    customer: CustomerNode,
}

#[derive(SimpleObject)]
struct CustomerToken {
    token: String,
}

/// Builds a REST handler's body, so its own validation applies.
fn body<T: serde::de::DeserializeOwned>(value: Value) -> Result<Json<T>> {
    serde_json::from_value(value).map(Json).map_err(|_| Error::new("Invalid input."))
}

fn at_most_50(count: usize) -> Result<()> {
    if count > 50 { Err(Error::new("At most 50 items per request.")) } else { Ok(()) }
}

struct Mutation;

#[Object]
impl Mutation {
    /// A guest cart, or the customer's own cart when a token is sent.
    #[graphql(name = "createEmptyCart")]
    async fn create_empty_cart(&self, ctx: &Context<'_>) -> Result<String> {
        let headers = headers(ctx)?;
        if headers.contains_key(larust_http::axum::http::header::AUTHORIZATION) {
            let _ = customer::create_cart(headers.clone()).await.map_err(api_error)?;
            return Ok(MINE.into());
        }
        let Json(id) = cart::create().await.map_err(api_error)?;
        Ok(id)
    }

    /// Items are added in order; a failing one leaves the earlier ones in.
    #[graphql(name = "addSimpleProductsToCart")]
    async fn add_simple_products_to_cart(
        &self,
        ctx: &Context<'_>,
        input: AddSimpleProductsToCartInput,
    ) -> Result<CartOutput> {
        at_most_50(input.cart_items.len())?;
        let id = cart_id(ctx, &input.cart_id).await?;
        for item in input.cart_items {
            let item = body(json!({ "cartItem": { "sku": item.data.sku, "qty": item.data.quantity } }))?;
            let _ = cart::add_item(Path(id.clone()), item).await.map_err(api_error)?;
        }
        Ok(CartOutput { cart: load_cart(ctx, &input.cart_id).await? })
    }

    /// A quantity of 0 removes the item, as in Magento.
    #[graphql(name = "updateCartItems")]
    async fn update_cart_items(&self, ctx: &Context<'_>, input: UpdateCartItemsInput) -> Result<CartOutput> {
        at_most_50(input.cart_items.len())?;
        let id = cart_id(ctx, &input.cart_id).await?;
        for item in input.cart_items {
            let path = Path((id.clone(), item.cart_item_id));
            if item.quantity == 0 {
                let _ = cart::remove_item(path).await.map_err(api_error)?;
            } else {
                let qty = body(json!({ "cartItem": { "qty": item.quantity } }))?;
                let _ = cart::update_item(path, qty).await.map_err(api_error)?;
            }
        }
        Ok(CartOutput { cart: load_cart(ctx, &input.cart_id).await? })
    }

    #[graphql(name = "removeItemFromCart")]
    async fn remove_item_from_cart(&self, ctx: &Context<'_>, input: RemoveItemFromCartInput) -> Result<CartOutput> {
        let id = cart_id(ctx, &input.cart_id).await?;
        let _ = cart::remove_item(Path((id, input.cart_item_id))).await.map_err(api_error)?;
        Ok(CartOutput { cart: load_cart(ctx, &input.cart_id).await? })
    }

    #[graphql(name = "applyCouponToCart")]
    async fn apply_coupon_to_cart(&self, ctx: &Context<'_>, input: ApplyCouponToCartInput) -> Result<CartOutput> {
        let id = cart_id(ctx, &input.cart_id).await?;
        let _ = cart::apply_coupon(Path((id, input.coupon_code))).await.map_err(api_error)?;
        Ok(CartOutput { cart: load_cart(ctx, &input.cart_id).await? })
    }

    #[graphql(name = "removeCouponFromCart")]
    async fn remove_coupon_from_cart(&self, ctx: &Context<'_>, input: CartIdInput) -> Result<CartOutput> {
        let id = cart_id(ctx, &input.cart_id).await?;
        let _ = cart::remove_coupon(Path(id)).await.map_err(api_error)?;
        Ok(CartOutput { cart: load_cart(ctx, &input.cart_id).await? })
    }

    #[graphql(name = "setShippingInformationOnCart")]
    async fn set_shipping_information(
        &self,
        ctx: &Context<'_>,
        input: SetShippingInformationInput,
    ) -> Result<CartOutput> {
        let id = cart_id(ctx, &input.cart_id).await?;
        let a = input.address;
        let info = body(json!({ "addressInformation": {
            "shipping_address": {
                "email": input.email, "firstname": a.firstname, "lastname": a.lastname, "street": a.street,
                "city": a.city, "postcode": a.postcode, "country_id": a.country_code, "region": a.region, "telephone": a.telephone,
            },
            "shipping_carrier_code": input.carrier_code, "shipping_method_code": input.method_code,
        }}))?;
        let _ = cart::shipping_information(Path(id), info).await.map_err(api_error)?;
        Ok(CartOutput { cart: load_cart(ctx, &input.cart_id).await? })
    }

    /// Takes the payment method as well: erust does not store it on the cart.
    #[graphql(name = "placeOrder")]
    async fn place_order(&self, ctx: &Context<'_>, input: PlaceOrderInput) -> Result<PlaceOrderOutput> {
        let id = cart_id(ctx, &input.cart_id).await?;
        let payment = body(json!({ "paymentMethod": {
            "method": input.payment_method.code, "po_number": input.payment_method.purchase_order_number,
            "extension_attributes": { "agreement_ids": input.agreement_ids },
        }}))?;
        let Json(order) = cart::place_order(Path(id), payment).await.map_err(api_error)?;
        Ok(PlaceOrderOutput { order: PlacedOrder { order_number: order.to_string() } })
    }

    // Hashing a password is slow on purpose, so two at most fit in a request.
    #[graphql(name = "createCustomerV2", complexity = "40 + child_complexity")]
    async fn create_customer(&self, input: CustomerCreateInput) -> Result<CustomerOutput> {
        let new = body(json!({
            "customer": { "email": input.email, "firstname": input.firstname, "lastname": input.lastname },
            "password": input.password,
        }))?;
        let Json(created) = customer::register(new).await.map_err(api_error)?;
        Ok(CustomerOutput { customer: CustomerNode(created) })
    }

    #[graphql(name = "generateCustomerToken", complexity = "40 + child_complexity")]
    async fn generate_customer_token(&self, email: String, password: String) -> Result<CustomerToken> {
        let credentials = body(json!({ "username": email, "password": password }))?;
        let Json(token) = customer::token(credentials).await.map_err(api_error)?;
        Ok(CustomerToken { token })
    }
}

fn schema() -> &'static ErustSchema {
    static SCHEMA: OnceLock<ErustSchema> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        // Bounds on nesting and size stop expensive queries, including
        // many aliased mutations in one request.
        Schema::build(Query, Mutation, EmptySubscription)
            .limit_depth(12)
            .limit_complexity(100)
            .finish()
    })
}

pub async fn handle(headers: HeaderMap, Json(request): Json<Request>) -> Json<Response> {
    Json(schema().execute(request.data(headers)).await)
}
