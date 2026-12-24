-- SQLite cannot ADD a column with a non-constant default, so triggers set it.
ALTER TABLE quotes ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0;
UPDATE quotes SET updated_at = unixepoch();
CREATE TRIGGER quotes_created AFTER INSERT ON quotes
BEGIN UPDATE quotes SET updated_at = unixepoch() WHERE id = NEW.id; END;
CREATE TRIGGER quotes_changed AFTER UPDATE OF email, shipping_address, coupon_code ON quotes
BEGIN UPDATE quotes SET updated_at = unixepoch() WHERE id = NEW.id; END;
CREATE TRIGGER quote_items_added AFTER INSERT ON quote_items
BEGIN UPDATE quotes SET updated_at = unixepoch() WHERE id = NEW.quote_id; END;
CREATE TRIGGER quote_items_changed AFTER UPDATE ON quote_items
BEGIN UPDATE quotes SET updated_at = unixepoch() WHERE id = NEW.quote_id; END;
