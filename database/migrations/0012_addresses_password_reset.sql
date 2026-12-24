CREATE TABLE customer_addresses (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    customer_id INTEGER NOT NULL REFERENCES customers(id),
    firstname TEXT NOT NULL,
    lastname TEXT NOT NULL,
    street TEXT NOT NULL,
    city TEXT NOT NULL,
    postcode TEXT NOT NULL,
    country_id TEXT NOT NULL,
    telephone TEXT NOT NULL
);

CREATE TABLE password_resets (
    customer_id INTEGER PRIMARY KEY REFERENCES customers(id),
    token_hash TEXT NOT NULL,
    expires_at INTEGER NOT NULL
);
