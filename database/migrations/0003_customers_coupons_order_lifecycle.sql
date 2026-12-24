CREATE TABLE customers (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    email TEXT NOT NULL UNIQUE COLLATE NOCASE,
    firstname TEXT NOT NULL,
    lastname TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    failures INTEGER NOT NULL DEFAULT 0,
    locked_until INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE customer_tokens (
    token_hash TEXT PRIMARY KEY,
    customer_id INTEGER NOT NULL REFERENCES customers(id),
    expires_at INTEGER NOT NULL
);

CREATE TABLE coupons (
    code TEXT PRIMARY KEY COLLATE NOCASE,
    percent INTEGER NOT NULL CHECK (percent BETWEEN 1 AND 100),
    is_active INTEGER NOT NULL DEFAULT 1
);

ALTER TABLE quotes ADD COLUMN customer_id INTEGER REFERENCES customers(id);
ALTER TABLE quotes ADD COLUMN coupon_code TEXT;
CREATE UNIQUE INDEX quotes_one_active_per_customer ON quotes(customer_id) WHERE is_active = 1;

ALTER TABLE sales_orders ADD COLUMN customer_id INTEGER REFERENCES customers(id);
ALTER TABLE sales_orders ADD COLUMN coupon_code TEXT;
ALTER TABLE sales_orders ADD COLUMN discount_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_orders ADD COLUMN invoiced INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_orders ADD COLUMN shipped INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_order_items ADD COLUMN product_id INTEGER REFERENCES products(id);
