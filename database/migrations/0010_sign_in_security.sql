-- Magento_TwoFactorAuth: the secret an authenticator app shares, one that is
-- not confirmed yet, and the last time step used, as a code is good once.
ALTER TABLE admin_users
    ADD COLUMN tfa_secret TEXT,
    ADD COLUMN tfa_new_secret TEXT,
    ADD COLUMN tfa_last_step BIGINT NOT NULL DEFAULT 0;

CREATE TABLE admin_password_resets (
    admin_id BIGINT PRIMARY KEY REFERENCES admin_users(id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL,
    expires_at BIGINT NOT NULL
);

-- Magento_Captcha: failed sign-ins by name and by address.
CREATE TABLE captcha_log (
    kind TEXT NOT NULL CHECK (kind IN ('customer', 'admin', 'ip')),
    value TEXT NOT NULL,
    count BIGINT NOT NULL DEFAULT 1,
    updated_at BIGINT NOT NULL DEFAULT unixepoch(),
    PRIMARY KEY (kind, value)
);
