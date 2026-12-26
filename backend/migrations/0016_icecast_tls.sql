-- An external Icecast with a self-signed certificate: connect without checking
-- who the certificate belongs to.
ALTER TABLE icecast_settings ADD COLUMN external_accept_any_certificate BOOLEAN NOT NULL DEFAULT false;
