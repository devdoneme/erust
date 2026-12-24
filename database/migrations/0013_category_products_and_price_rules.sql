-- Magento_Catalog category links, special prices, and Magento_CatalogRule.
CREATE TABLE category_products (
    category_id INTEGER NOT NULL REFERENCES categories(id),
    product_id INTEGER NOT NULL REFERENCES products(id),
    position INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (category_id, product_id)
);
CREATE INDEX category_products_product ON category_products(product_id);

-- A product also belongs to every ancestor of its categories (anchors).
-- UNION, not UNION ALL, so a parent loop in bad data still terminates.
CREATE VIEW category_product_index AS
WITH RECURSIVE anchors (category_id, product_id) AS (
    SELECT category_id, product_id FROM category_products
    UNION
    SELECT c.parent_id, a.product_id FROM anchors a JOIN categories c ON c.id = a.category_id
    WHERE c.parent_id IS NOT NULL
)
SELECT category_id, product_id FROM anchors;

-- Dates are 'YYYY-MM-DD' in UTC, both ends inclusive; NULL means open.
ALTER TABLE products ADD COLUMN special_price_cents INTEGER;
ALTER TABLE products ADD COLUMN special_from_date TEXT;
ALTER TABLE products ADD COLUMN special_to_date TEXT;

-- amount: hundredths of a percent for *_percent actions, cents for *_fixed.
-- skus / category_ids: JSON arrays; an empty one does not restrict.
CREATE TABLE catalog_rules (
    rule_id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    is_active INTEGER NOT NULL DEFAULT 1,
    from_date TEXT,
    to_date TEXT,
    simple_action TEXT NOT NULL CHECK (simple_action IN ('by_percent', 'by_fixed', 'to_percent', 'to_fixed')),
    amount INTEGER NOT NULL CHECK (amount >= 0),
    skus TEXT NOT NULL DEFAULT '[]',
    category_ids TEXT NOT NULL DEFAULT '[]',
    sort_order INTEGER NOT NULL DEFAULT 0,
    stop_rules_processing INTEGER NOT NULL DEFAULT 0
);

-- Filled by the indexer for yesterday, today and tomorrow, like Magento.
CREATE TABLE catalogrule_product_price (
    product_id INTEGER NOT NULL REFERENCES products(id),
    rule_date TEXT NOT NULL,
    price_cents INTEGER NOT NULL,
    PRIMARY KEY (product_id, rule_date)
);

-- The price a shopper pays: the lowest of regular, special and rule price.
CREATE VIEW product_prices AS
SELECT p.id AS product_id, MIN(
    p.price_cents,
    CASE WHEN p.special_price_cents IS NOT NULL
        AND COALESCE(p.special_from_date, '0000-01-01') <= date('now')
        AND COALESCE(p.special_to_date, '9999-12-31') >= date('now')
        THEN p.special_price_cents ELSE p.price_cents END,
    COALESCE((SELECT r.price_cents FROM catalogrule_product_price r
        WHERE r.product_id = p.id AND r.rule_date = date('now')), p.price_cents)
) AS final_cents
FROM products p;
