-- Magento_Store: websites > store groups > store views. Id 0 is the "admin"
-- scope: values that apply everywhere.
CREATE TABLE websites (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    code TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    sort_order INTEGER NOT NULL DEFAULT 0,
    is_default INTEGER NOT NULL DEFAULT 0,
    default_group_id INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE store_groups (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    website_id INTEGER NOT NULL REFERENCES websites(id),
    code TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    root_category_id INTEGER NOT NULL,
    default_store_id INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE stores (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    code TEXT NOT NULL UNIQUE,
    website_id INTEGER NOT NULL REFERENCES websites(id),
    group_id INTEGER NOT NULL REFERENCES store_groups(id),
    name TEXT NOT NULL,
    sort_order INTEGER NOT NULL DEFAULT 0,
    is_active INTEGER NOT NULL DEFAULT 1
);
INSERT INTO websites (id, code, name, is_default, default_group_id) VALUES (0, 'admin', 'Admin', 0, 0), (1, 'base', 'Main Website', 1, 1);
INSERT INTO store_groups (id, website_id, code, name, root_category_id, default_store_id)
VALUES (0, 0, 'default', 'Default', 0, 0), (1, 1, 'main_website_store', 'Main Website Store', 2, 1);
INSERT INTO stores (id, code, website_id, group_id, name) VALUES (0, 'admin', 0, 0, 'Admin'), (1, 'default', 1, 1, 'Default Store View');

-- Scoped settings: a store's value wins over its website's, then the default.
CREATE TABLE core_config_data (
    scope TEXT NOT NULL CHECK (scope IN ('default', 'websites', 'stores')),
    scope_id INTEGER NOT NULL,
    path TEXT NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (scope, scope_id, path)
);

-- rate_e12: units of currency_to for one unit of currency_from, times 10^12.
CREATE TABLE directory_currency_rate (
    currency_from TEXT NOT NULL,
    currency_to TEXT NOT NULL,
    rate_e12 INTEGER NOT NULL CHECK (rate_e12 > 0),
    PRIMARY KEY (currency_from, currency_to)
);

-- Catalog per website and store view.
CREATE TABLE product_websites (
    product_id INTEGER NOT NULL REFERENCES products(id),
    website_id INTEGER NOT NULL REFERENCES websites(id),
    PRIMARY KEY (product_id, website_id)
);
INSERT INTO product_websites (product_id, website_id) SELECT id, 1 FROM products;
CREATE TRIGGER products_default_website AFTER INSERT ON products
BEGIN
    INSERT INTO product_websites (product_id, website_id) SELECT NEW.id, id FROM websites WHERE is_default = 1;
END;

-- NULL means "use the default value".
CREATE TABLE product_store_values (
    product_id INTEGER NOT NULL REFERENCES products(id),
    store_id INTEGER NOT NULL REFERENCES stores(id),
    name TEXT,
    status INTEGER,
    PRIMARY KEY (product_id, store_id)
);
-- Only read while catalog/price/scope is 1 (website).
CREATE TABLE product_website_prices (
    product_id INTEGER NOT NULL REFERENCES products(id),
    website_id INTEGER NOT NULL REFERENCES websites(id),
    price_cents INTEGER CHECK (price_cents >= 0),
    special_price_cents INTEGER CHECK (special_price_cents >= 0),
    PRIMARY KEY (product_id, website_id)
);
CREATE TABLE category_store_values (
    category_id INTEGER NOT NULL REFERENCES categories(id),
    store_id INTEGER NOT NULL REFERENCES stores(id),
    name TEXT,
    is_active INTEGER,
    PRIMARY KEY (category_id, store_id)
);

ALTER TABLE catalog_rules ADD COLUMN website_ids TEXT NOT NULL DEFAULT '[]';
ALTER TABLE sales_rules ADD COLUMN website_ids TEXT NOT NULL DEFAULT '[]';

-- Rule prices per website as well.
DROP VIEW product_prices;
ALTER TABLE catalogrule_product_price RENAME TO catalogrule_product_price_old;
CREATE TABLE catalogrule_product_price (
    product_id INTEGER NOT NULL REFERENCES products(id),
    website_id INTEGER NOT NULL,
    group_id INTEGER NOT NULL,
    rule_date TEXT NOT NULL,
    price_cents INTEGER NOT NULL,
    PRIMARY KEY (product_id, website_id, group_id, rule_date)
);
INSERT INTO catalogrule_product_price (product_id, website_id, group_id, rule_date, price_cents)
SELECT o.product_id, w.id, o.group_id, o.rule_date, o.price_cents
FROM catalogrule_product_price_old o CROSS JOIN websites w;
DROP TABLE catalogrule_product_price_old;

CREATE VIEW product_regular_prices AS
SELECT p.id AS product_id, w.id AS website_id,
    COALESCE(o.price_cents, p.price_cents) AS price_cents,
    COALESCE(o.special_price_cents, p.special_price_cents) AS special_price_cents,
    p.special_from_date, p.special_to_date
FROM products p CROSS JOIN websites w
LEFT JOIN product_website_prices o ON o.product_id = p.id AND o.website_id = w.id
    AND EXISTS (SELECT 1 FROM core_config_data
        WHERE scope = 'default' AND scope_id = 0 AND path = 'catalog/price/scope' AND value = '1');

CREATE VIEW product_prices AS
SELECT p.product_id, p.website_id, g.id AS group_id, MIN(
    p.price_cents,
    CASE WHEN p.special_price_cents IS NOT NULL
        AND COALESCE(p.special_from_date, '0000-01-01') <= date('now')
        AND COALESCE(p.special_to_date, '9999-12-31') >= date('now')
        THEN p.special_price_cents ELSE p.price_cents END,
    COALESCE((SELECT r.price_cents FROM catalogrule_product_price r
        WHERE r.product_id = p.product_id AND r.website_id = p.website_id AND r.group_id = g.id
        AND r.rule_date = date('now')), p.price_cents)
) AS final_cents
FROM product_regular_prices p CROSS JOIN customer_groups g;

-- A product as one store view shows it to a visitor. Store 0 has them all.
CREATE VIEW store_products AS
SELECT s.id AS store_id, p.id, p.sku, COALESCE(v.name, p.name) AS name, r.price_cents,
    COALESCE(v.status, p.status) AS status, p.type_id, p.qty, f.final_cents
FROM products p CROSS JOIN stores s
JOIN product_regular_prices r ON r.product_id = p.id AND r.website_id = s.website_id
JOIN product_prices f ON f.product_id = p.id AND f.website_id = s.website_id AND f.group_id = 0
LEFT JOIN product_store_values v ON v.product_id = p.id AND v.store_id = s.id
WHERE s.id = 0 OR EXISTS (SELECT 1 FROM product_websites w WHERE w.product_id = p.id AND w.website_id = s.website_id);

CREATE VIEW store_categories AS
SELECT s.id AS store_id, c.id, c.parent_id, COALESCE(v.name, c.name) AS name,
    COALESCE(v.is_active, c.is_active) AS is_active, c.position
FROM categories c CROSS JOIN stores s
LEFT JOIN category_store_values v ON v.category_id = c.id AND v.store_id = s.id;

-- Search documents for products whose name differs in a store view.
CREATE VIRTUAL TABLE product_store_search USING fts5(
    sku, name, attributes, store_id UNINDEXED, product_id UNINDEXED, tokenize = 'unicode61 remove_diacritics 2');

-- A page for one store view wins over the page for all of them (0).
CREATE TABLE cms_pages_new (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    identifier TEXT NOT NULL,
    store_id INTEGER NOT NULL DEFAULT 0 REFERENCES stores(id),
    title TEXT NOT NULL,
    content TEXT NOT NULL,
    is_active INTEGER NOT NULL DEFAULT 1,
    UNIQUE (identifier, store_id)
);
INSERT INTO cms_pages_new (id, identifier, title, content, is_active)
SELECT id, identifier, title, content, is_active FROM cms_pages;
DROP TABLE cms_pages;
ALTER TABLE cms_pages_new RENAME TO cms_pages;

-- Accounts are shared by all websites (Magento's "Global" account sharing).
ALTER TABLE customers ADD COLUMN store_id INTEGER NOT NULL DEFAULT 1;

-- Carts belong to a website; the store view follows the shopper.
ALTER TABLE quotes ADD COLUMN store_id INTEGER NOT NULL DEFAULT 1;
ALTER TABLE quotes ADD COLUMN website_id INTEGER NOT NULL DEFAULT 1;
DROP INDEX quotes_one_active_per_customer;
CREATE UNIQUE INDEX quotes_one_active_per_customer ON quotes(customer_id, website_id) WHERE is_active = 1;

-- The existing *_cents columns are in the base currency; order_* columns are
-- what the shopper saw and pays.
ALTER TABLE sales_orders ADD COLUMN store_id INTEGER NOT NULL DEFAULT 1;
ALTER TABLE sales_orders ADD COLUMN base_currency_code TEXT NOT NULL DEFAULT 'USD';
ALTER TABLE sales_orders ADD COLUMN order_currency_code TEXT NOT NULL DEFAULT 'USD';
ALTER TABLE sales_orders ADD COLUMN base_to_order_rate_e12 INTEGER NOT NULL DEFAULT 1000000000000;
ALTER TABLE sales_orders ADD COLUMN order_subtotal_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_orders ADD COLUMN order_discount_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_orders ADD COLUMN order_tax_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_orders ADD COLUMN order_shipping_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_orders ADD COLUMN order_grand_total_cents INTEGER NOT NULL DEFAULT 0;
UPDATE sales_orders SET order_subtotal_cents = subtotal_cents, order_discount_cents = discount_cents,
    order_tax_cents = tax_cents, order_shipping_cents = shipping_cents, order_grand_total_cents = grand_total_cents;
ALTER TABLE sales_order_items ADD COLUMN order_price_cents INTEGER NOT NULL DEFAULT 0;
UPDATE sales_order_items SET order_price_cents = price_cents;

ALTER TABLE sales_invoices ADD COLUMN order_subtotal_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_invoices ADD COLUMN order_discount_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_invoices ADD COLUMN order_tax_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_invoices ADD COLUMN order_shipping_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_invoices ADD COLUMN order_grand_total_cents INTEGER NOT NULL DEFAULT 0;
UPDATE sales_invoices SET order_subtotal_cents = subtotal_cents, order_discount_cents = discount_cents,
    order_tax_cents = tax_cents, order_shipping_cents = shipping_cents, order_grand_total_cents = grand_total_cents;
ALTER TABLE sales_creditmemos ADD COLUMN order_subtotal_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_creditmemos ADD COLUMN order_discount_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_creditmemos ADD COLUMN order_tax_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_creditmemos ADD COLUMN order_shipping_cents INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sales_creditmemos ADD COLUMN order_grand_total_cents INTEGER NOT NULL DEFAULT 0;
UPDATE sales_creditmemos SET order_subtotal_cents = subtotal_cents, order_discount_cents = discount_cents,
    order_tax_cents = tax_cents, order_shipping_cents = shipping_cents, order_grand_total_cents = grand_total_cents;
