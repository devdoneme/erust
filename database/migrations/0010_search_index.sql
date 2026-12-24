-- Magento_CatalogSearch: a full-text index kept up to date on save.
CREATE VIRTUAL TABLE product_search USING fts5(sku, name, attributes, tokenize = 'unicode61 remove_diacritics 2');

INSERT INTO product_search (rowid, sku, name, attributes)
SELECT p.id, p.sku, p.name,
    COALESCE((SELECT group_concat(a.value, ' ') FROM product_attributes a WHERE a.product_id = p.id), '')
FROM products p;

CREATE TRIGGER product_search_insert AFTER INSERT ON products
BEGIN
    INSERT INTO product_search (rowid, sku, name, attributes) VALUES (NEW.id, NEW.sku, NEW.name, '');
END;
CREATE TRIGGER product_search_update AFTER UPDATE OF sku, name ON products
BEGIN
    UPDATE product_search SET sku = NEW.sku, name = NEW.name WHERE rowid = NEW.id;
END;
CREATE TRIGGER product_search_delete AFTER DELETE ON products
BEGIN
    DELETE FROM product_search WHERE rowid = OLD.id;
END;

CREATE TRIGGER product_search_attribute_insert AFTER INSERT ON product_attributes
BEGIN
    UPDATE product_search SET attributes = COALESCE((SELECT group_concat(value, ' ')
        FROM product_attributes WHERE product_id = NEW.product_id), '') WHERE rowid = NEW.product_id;
END;
CREATE TRIGGER product_search_attribute_update AFTER UPDATE ON product_attributes
BEGIN
    UPDATE product_search SET attributes = COALESCE((SELECT group_concat(value, ' ')
        FROM product_attributes WHERE product_id = NEW.product_id), '') WHERE rowid = NEW.product_id;
END;
CREATE TRIGGER product_search_attribute_delete AFTER DELETE ON product_attributes
BEGIN
    UPDATE product_search SET attributes = COALESCE((SELECT group_concat(value, ' ')
        FROM product_attributes WHERE product_id = OLD.product_id), '') WHERE rowid = OLD.product_id;
END;
