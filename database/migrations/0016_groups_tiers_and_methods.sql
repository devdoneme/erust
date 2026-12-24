-- Magento_Customer groups. 0 is a visitor who is not signed in.
CREATE TABLE customer_groups (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    code TEXT NOT NULL UNIQUE COLLATE NOCASE
);
INSERT INTO customer_groups (id, code) VALUES (0, 'NOT LOGGED IN'), (1, 'General'), (2, 'Wholesale'), (3, 'Retailer');
ALTER TABLE customers ADD COLUMN group_id INTEGER NOT NULL DEFAULT 1;

-- group_id -1 is every group. amount: cents, or hundredths of a percent off.
CREATE TABLE tier_prices (
    product_id INTEGER NOT NULL REFERENCES products(id),
    group_id INTEGER NOT NULL,
    qty INTEGER NOT NULL CHECK (qty > 0),
    price_type TEXT NOT NULL CHECK (price_type IN ('fixed', 'discount')),
    amount INTEGER NOT NULL CHECK (amount >= 0),
    PRIMARY KEY (product_id, group_id, qty)
);

-- JSON arrays of group ids; an empty one does not restrict.
ALTER TABLE catalog_rules ADD COLUMN group_ids TEXT NOT NULL DEFAULT '[]';
ALTER TABLE sales_rules ADD COLUMN group_ids TEXT NOT NULL DEFAULT '[]';

-- Catalog rule prices now differ per group. Existing rows apply to all.
DROP VIEW product_prices;
ALTER TABLE catalogrule_product_price RENAME TO catalogrule_product_price_old;
CREATE TABLE catalogrule_product_price (
    product_id INTEGER NOT NULL REFERENCES products(id),
    group_id INTEGER NOT NULL,
    rule_date TEXT NOT NULL,
    price_cents INTEGER NOT NULL,
    PRIMARY KEY (product_id, group_id, rule_date)
);
INSERT INTO catalogrule_product_price (product_id, group_id, rule_date, price_cents)
SELECT o.product_id, g.id, o.rule_date, o.price_cents
FROM catalogrule_product_price_old o CROSS JOIN customer_groups g;
DROP TABLE catalogrule_product_price_old;

CREATE VIEW product_prices AS
SELECT p.id AS product_id, g.id AS group_id, MIN(
    p.price_cents,
    CASE WHEN p.special_price_cents IS NOT NULL
        AND COALESCE(p.special_from_date, '0000-01-01') <= date('now')
        AND COALESCE(p.special_to_date, '9999-12-31') >= date('now')
        THEN p.special_price_cents ELSE p.price_cents END,
    COALESCE((SELECT r.price_cents FROM catalogrule_product_price r
        WHERE r.product_id = p.id AND r.group_id = g.id AND r.rule_date = date('now')), p.price_cents)
) AS final_cents
FROM products p CROSS JOIN customer_groups g;

-- Magento_OfflineShipping / Magento_OfflinePayments choices.
ALTER TABLE quotes ADD COLUMN shipping_method TEXT NOT NULL DEFAULT 'flatrate_flatrate';
ALTER TABLE quotes ADD COLUMN payment_method TEXT;
ALTER TABLE quotes ADD COLUMN po_number TEXT;
ALTER TABLE sales_orders ADD COLUMN shipping_method TEXT NOT NULL DEFAULT 'flatrate_flatrate';
ALTER TABLE sales_orders ADD COLUMN po_number TEXT;

-- Table rates by order value; '*' matches any country or postcode.
CREATE TABLE shipping_tablerates (
    country_id TEXT NOT NULL COLLATE NOCASE,
    postcode TEXT NOT NULL COLLATE NOCASE,
    min_subtotal_cents INTEGER NOT NULL CHECK (min_subtotal_cents >= 0),
    price_cents INTEGER NOT NULL CHECK (price_cents >= 0),
    PRIMARY KEY (country_id, postcode, min_subtotal_cents)
);
