-- Magento_SalesRule: cart price rules, replacing the percentage-only coupons.
-- amount: hundredths of a percent for by_percent, cents for *_fixed, and the
-- number of free units for buy_x_get_y (discount_step is X).
CREATE TABLE sales_rules (
    rule_id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    is_active INTEGER NOT NULL DEFAULT 1,
    from_date TEXT,
    to_date TEXT,
    -- NULL applies the rule to every cart.
    coupon_code TEXT UNIQUE COLLATE NOCASE,
    simple_action TEXT NOT NULL CHECK (simple_action IN ('by_percent', 'by_fixed', 'cart_fixed', 'buy_x_get_y')),
    amount INTEGER NOT NULL CHECK (amount >= 0),
    -- Most units per line to discount; 0 is unlimited.
    discount_qty INTEGER NOT NULL DEFAULT 0,
    discount_step INTEGER NOT NULL DEFAULT 0,
    min_subtotal_cents INTEGER NOT NULL DEFAULT 0,
    skus TEXT NOT NULL DEFAULT '[]',
    category_ids TEXT NOT NULL DEFAULT '[]',
    sort_order INTEGER NOT NULL DEFAULT 0,
    stop_rules_processing INTEGER NOT NULL DEFAULT 0,
    -- 0 is unlimited.
    uses_per_coupon INTEGER NOT NULL DEFAULT 0,
    uses_per_customer INTEGER NOT NULL DEFAULT 0,
    times_used INTEGER NOT NULL DEFAULT 0
);

INSERT INTO sales_rules (name, is_active, coupon_code, simple_action, amount)
SELECT code, is_active, code, 'by_percent', percent * 100 FROM coupons;
DROP TABLE coupons;

-- Which rules discounted an order; also the per-customer usage record.
CREATE TABLE sales_order_rules (
    order_id INTEGER NOT NULL REFERENCES sales_orders(entity_id),
    rule_id INTEGER NOT NULL,
    PRIMARY KEY (order_id, rule_id)
);
CREATE INDEX sales_order_rules_rule ON sales_order_rules(rule_id);
