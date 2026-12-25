-- Catalog without EAV: attributes are JSONB on the product, described by a
-- JSON Schema on the category. A new line of business is a row in categories.
--
-- products has both of the usual levels: a configurable product is the general
-- one (SPU) with its specs, and the simple products linked to it by
-- product_relations are what is sold (SKU), with their variant_options. A
-- simple product without a parent is both.
ALTER TABLE categories
    ADD COLUMN slug TEXT UNIQUE,
    ADD COLUMN attribute_schema JSONB NOT NULL DEFAULT '{}'::JSONB CHECK (jsonb_typeof(attribute_schema) = 'object'),
    ADD COLUMN created_at TIMESTAMPTZ NOT NULL DEFAULT now();

ALTER TABLE products
    -- The category whose schema the attributes follow; it can be listed in others.
    ADD COLUMN category_id BIGINT REFERENCES categories(id),
    ADD COLUMN brand_id BIGINT,
    ADD COLUMN slug TEXT UNIQUE,
    ADD COLUMN barcode TEXT UNIQUE,
    ADD COLUMN cost_price_cents BIGINT NOT NULL DEFAULT 0 CHECK (cost_price_cents >= 0),
    ADD COLUMN weight_gram BIGINT NOT NULL DEFAULT 0 CHECK (weight_gram >= 0),
    ADD COLUMN specs JSONB NOT NULL DEFAULT '{}'::JSONB CHECK (jsonb_typeof(specs) = 'object'),
    ADD COLUMN variant_options JSONB NOT NULL DEFAULT '{}'::JSONB CHECK (jsonb_typeof(variant_options) = 'object'),
    ADD COLUMN created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    ADD COLUMN updated_at TIMESTAMPTZ NOT NULL DEFAULT now();
CREATE INDEX products_specs ON products USING GIN (specs jsonb_path_ops);
CREATE INDEX products_variant_options ON products USING GIN (variant_options jsonb_path_ops);
CREATE INDEX products_category_status ON products (category_id, status);
CREATE INDEX product_relations_child ON product_relations (child_id);

-- The attributes one by one, for the Magento API, which knows only texts.
CREATE VIEW product_attributes AS
SELECT p.id AS product_id, a.key AS attribute_code, a.value
FROM products p CROSS JOIN LATERAL jsonb_each_text(p.specs || p.variant_options) a;

-- Full-text search that ignores case and accents. Everything but letters and
-- digits separates words, so 24-MB01 is found as "24", "mb01" and "24-MB01".
CREATE TEXT SEARCH CONFIGURATION shop (COPY = simple);
ALTER TEXT SEARCH CONFIGURATION shop
    ALTER MAPPING FOR word, numword, asciiword WITH unaccent, simple;
CREATE FUNCTION search_words(text TEXT) RETURNS tsvector LANGUAGE sql STABLE
    AS $$ SELECT to_tsvector('shop', regexp_replace(COALESCE(text, ''), '[^[:alnum:]]+', ' ', 'g')) $$;
-- store_id 0 is the general document; a store view has its own for each
-- product it renames.
CREATE TABLE product_search (
    product_id BIGINT NOT NULL REFERENCES products(id) ON DELETE CASCADE,
    store_id BIGINT NOT NULL,
    document tsvector NOT NULL,
    PRIMARY KEY (product_id, store_id)
);
CREATE INDEX product_search_document ON product_search USING GIN (document);

CREATE FUNCTION product_search_refresh(product BIGINT) RETURNS void LANGUAGE sql AS $$
    DELETE FROM product_search s WHERE s.product_id = product AND s.store_id > 0 AND NOT EXISTS (
        SELECT 1 FROM product_store_values v WHERE v.product_id = product AND v.store_id = s.store_id AND v.name IS NOT NULL);
    INSERT INTO product_search (product_id, store_id, document)
    SELECT p.id, n.store_id, setweight(search_words(p.sku || ' ' || COALESCE(p.barcode, '')), 'A') || setweight(search_words(n.name), 'B')
        || setweight(search_words((SELECT string_agg(a.value, ' ') FROM jsonb_each_text(p.specs || p.variant_options) a)), 'C')
    FROM products p JOIN (SELECT 0 AS store_id, q.name FROM products q WHERE q.id = product
        UNION ALL SELECT v.store_id, v.name FROM product_store_values v
        WHERE v.product_id = product AND v.name IS NOT NULL AND v.store_id > 0) n ON TRUE
    WHERE p.id = product
    ON CONFLICT (product_id, store_id) DO UPDATE SET document = excluded.document
$$;
CREATE FUNCTION products_changed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN PERFORM product_search_refresh(NEW.id); RETURN NULL; END $$;
CREATE TRIGGER products_search_new AFTER INSERT ON products
    FOR EACH ROW EXECUTE FUNCTION products_changed();
CREATE TRIGGER products_search_changed AFTER UPDATE OF sku, name, specs, variant_options, barcode ON products
    FOR EACH ROW EXECUTE FUNCTION products_changed();
CREATE FUNCTION product_store_values_changed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN PERFORM product_search_refresh(COALESCE(NEW.product_id, OLD.product_id)); RETURN NULL; END $$;
CREATE TRIGGER product_store_values_search AFTER INSERT OR UPDATE OR DELETE ON product_store_values
    FOR EACH ROW EXECUTE FUNCTION product_store_values_changed();

ALTER TABLE products
    -- What status 2 (disabled) means.
    ADD COLUMN disabled_as TEXT NOT NULL DEFAULT 'draft' CHECK (disabled_as IN ('draft', 'archived'));

-- Products whose search document is out of date. version tells a change made
-- while the old document was being sent.
CREATE TABLE catalog_index_queue (
    product_id BIGINT PRIMARY KEY REFERENCES products(id) ON DELETE CASCADE,
    version BIGINT NOT NULL DEFAULT 1
);
CREATE FUNCTION catalog_index_enqueue() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO catalog_index_queue (product_id) VALUES (NEW.id)
    ON CONFLICT (product_id) DO UPDATE SET version = catalog_index_queue.version + 1;
    RETURN NULL;
END $$;
CREATE TRIGGER products_index_new AFTER INSERT ON products
    FOR EACH ROW EXECUTE FUNCTION catalog_index_enqueue();
CREATE TRIGGER products_index_changed
    AFTER UPDATE OF sku, name, price_cents, status, category_id, brand_id, barcode, specs, variant_options ON products
    FOR EACH ROW EXECUTE FUNCTION catalog_index_enqueue();
CREATE FUNCTION relation_index_enqueue() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO catalog_index_queue (product_id) VALUES (COALESCE(NEW.child_id, OLD.child_id))
    ON CONFLICT (product_id) DO UPDATE SET version = catalog_index_queue.version + 1;
    RETURN NULL;
END $$;
CREATE TRIGGER product_relations_index AFTER INSERT OR DELETE ON product_relations
    FOR EACH ROW EXECUTE FUNCTION relation_index_enqueue();
