-- ---------------------------------------------------------------
-- Permissions on playlists, like those on stations
-- ---------------------------------------------------------------
-- Hold on every playlist, including ones created later.
ALTER TABLE roles ADD COLUMN all_playlists_permissions TEXT[] NOT NULL DEFAULT '{}';

CREATE TABLE role_playlists (
    role_id UUID NOT NULL REFERENCES roles(id) ON DELETE CASCADE,
    playlist_id UUID NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
    permissions TEXT[] NOT NULL DEFAULT '{}',
    PRIMARY KEY (role_id, playlist_id)
);
CREATE INDEX idx_role_playlists_playlist ON role_playlists(playlist_id);

-- Roles keep what they gave: `library.view` showed every playlist, and
-- `playlists.edit` allowed everything with them.
UPDATE roles SET all_playlists_permissions = ARRAY['playlist.view'] WHERE 'library.view' = ANY(permissions);
UPDATE roles
SET permissions = array_replace(permissions, 'playlists.edit', 'playlists.create'),
    all_playlists_permissions = ARRAY['playlist.delete', 'playlist.edit', 'playlist.songs', 'playlist.view']
WHERE 'playlists.edit' = ANY(permissions);
