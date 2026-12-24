-- Subset of Magento Open Source's catalog/EAV tables, with made-up data.
CREATE TABLE eav_entity_type (entity_type_id SMALLINT UNSIGNED PRIMARY KEY, entity_type_code VARCHAR(50) NOT NULL);
CREATE TABLE eav_attribute (attribute_id SMALLINT UNSIGNED PRIMARY KEY, entity_type_id SMALLINT UNSIGNED NOT NULL,
    attribute_code VARCHAR(255) NOT NULL, backend_type VARCHAR(8) NOT NULL);
CREATE TABLE catalog_product_entity (entity_id INT UNSIGNED PRIMARY KEY, attribute_set_id SMALLINT UNSIGNED NOT NULL,
    type_id VARCHAR(32) NOT NULL, sku VARCHAR(64) NOT NULL,
    updated_at TIMESTAMP NOT NULL DEFAULT '2020-01-01 00:00:00');
CREATE TABLE catalog_product_entity_varchar (value_id INT AUTO_INCREMENT PRIMARY KEY, attribute_id SMALLINT UNSIGNED,
    store_id SMALLINT UNSIGNED, entity_id INT UNSIGNED, value VARCHAR(255), UNIQUE (entity_id, attribute_id, store_id));
CREATE TABLE catalog_product_entity_int (value_id INT AUTO_INCREMENT PRIMARY KEY, attribute_id SMALLINT UNSIGNED,
    store_id SMALLINT UNSIGNED, entity_id INT UNSIGNED, value INT, UNIQUE (entity_id, attribute_id, store_id));
CREATE TABLE catalog_product_entity_decimal (value_id INT AUTO_INCREMENT PRIMARY KEY, attribute_id SMALLINT UNSIGNED,
    store_id SMALLINT UNSIGNED, entity_id INT UNSIGNED, value DECIMAL(20,6), UNIQUE (entity_id, attribute_id, store_id));
CREATE TABLE cataloginventory_stock_item (item_id INT AUTO_INCREMENT PRIMARY KEY, product_id INT UNSIGNED,
    stock_id SMALLINT UNSIGNED, qty DECIMAL(12,4), is_in_stock SMALLINT UNSIGNED);

INSERT INTO eav_entity_type VALUES (3, 'catalog_category'), (4, 'catalog_product');
INSERT INTO eav_attribute VALUES (45, 3, 'name', 'varchar'), (73, 4, 'name', 'varchar'),
    (77, 4, 'price', 'decimal'), (97, 4, 'status', 'int'), (99, 4, 'visibility', 'int');
INSERT INTO catalog_product_entity (entity_id, attribute_set_id, type_id, sku) VALUES (1, 4, 'simple', 'FX-1'), (2, 4, 'configurable', 'FX-2');
INSERT INTO catalog_product_entity_varchar (attribute_id, store_id, entity_id, value) VALUES
    (73, 0, 1, 'Fixture Bag'), (73, 1, 1, 'Sac'), (73, 0, 2, 'Fixture Shirt');
INSERT INTO catalog_product_entity_decimal (attribute_id, store_id, entity_id, value) VALUES (77, 0, 1, 34.5);
INSERT INTO catalog_product_entity_int (attribute_id, store_id, entity_id, value) VALUES
    (97, 0, 1, 1), (99, 0, 1, 4), (97, 0, 2, 2), (99, 0, 2, 4);
INSERT INTO cataloginventory_stock_item (product_id, stock_id, qty, is_in_stock) VALUES (1, 1, 7, 1);

CREATE TABLE catalog_category_entity (entity_id INT UNSIGNED PRIMARY KEY, parent_id INT UNSIGNED NOT NULL,
    position INT NOT NULL, level INT NOT NULL);
CREATE TABLE catalog_category_entity_varchar LIKE catalog_product_entity_varchar;
CREATE TABLE catalog_category_entity_int LIKE catalog_product_entity_int;

INSERT INTO eav_attribute VALUES (46, 3, 'is_active', 'int');
INSERT INTO catalog_category_entity VALUES (1, 0, 0, 0), (2, 1, 1, 1), (3, 2, 1, 2);
INSERT INTO catalog_category_entity_varchar (attribute_id, store_id, entity_id, value) VALUES
    (45, 0, 1, 'Root Catalog'), (45, 0, 2, 'Default Category'), (45, 0, 3, 'Gear'), (45, 1, 3, 'Equipement');
INSERT INTO catalog_category_entity_int (attribute_id, store_id, entity_id, value) VALUES (46, 0, 2, 1), (46, 0, 3, 0);

CREATE TABLE store (store_id SMALLINT UNSIGNED PRIMARY KEY, code VARCHAR(32));
INSERT INTO store VALUES (0, 'admin'), (1, 'fr');
CREATE TABLE catalog_eav_attribute (attribute_id SMALLINT UNSIGNED PRIMARY KEY, is_global SMALLINT UNSIGNED NOT NULL);
INSERT INTO catalog_eav_attribute VALUES (73, 0), (77, 1), (97, 2), (99, 0);
