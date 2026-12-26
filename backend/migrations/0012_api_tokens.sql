-- NULL: everything the account may do. Otherwise names from
-- src/auth/scopes.rs.
ALTER TABLE api_keys ADD COLUMN scopes TEXT[];
-- NULL: every station the account may see.
ALTER TABLE api_keys ADD COLUMN station_ids UUID[];
