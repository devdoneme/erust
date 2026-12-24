CREATE TABLE quotes (
    id TEXT PRIMARY KEY,
    is_active INTEGER NOT NULL DEFAULT 1,
    email TEXT,
    shipping_address TEXT
);

CREATE TABLE quote_items (
    item_id INTEGER PRIMARY KEY AUTOINCREMENT,
    quote_id TEXT NOT NULL REFERENCES quotes(id),
    product_id INTEGER NOT NULL REFERENCES products(id),
    qty INTEGER NOT NULL CHECK (qty > 0),
    UNIQUE (quote_id, product_id)
);

CREATE TABLE sales_orders (
    entity_id INTEGER PRIMARY KEY AUTOINCREMENT,
    quote_id TEXT NOT NULL UNIQUE REFERENCES quotes(id),
    status TEXT NOT NULL,
    customer_email TEXT NOT NULL,
    shipping_address TEXT NOT NULL,
    payment_method TEXT NOT NULL,
    subtotal_cents INTEGER NOT NULL,
    shipping_cents INTEGER NOT NULL,
    grand_total_cents INTEGER NOT NULL
);

CREATE TABLE sales_order_items (
    item_id INTEGER PRIMARY KEY AUTOINCREMENT,
    order_id INTEGER NOT NULL REFERENCES sales_orders(entity_id),
    sku TEXT NOT NULL,
    name TEXT NOT NULL,
    price_cents INTEGER NOT NULL,
    qty_ordered INTEGER NOT NULL
);
