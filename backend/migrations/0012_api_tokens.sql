-- NULL: everything the account may do. Otherwise permission names, see
-- src/auth/permissions.rs.
ALTER TABLE api_keys ADD COLUMN scopes TEXT[];
-- NULL: every station the account may see.
ALTER TABLE api_keys ADD COLUMN station_ids UUID[];
