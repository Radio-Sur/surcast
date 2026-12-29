-- At least one row for every table that is part of a backup, with the values
-- that are easy to get wrong.
INSERT INTO users (id, username, password_hash, role, last_login_at) VALUES
    ('00000000-0000-0000-0000-0000000000a1', 'admin', 'hash-a', 'admin', '2026-01-02 03:04:05.678901+00'),
    ('00000000-0000-0000-0000-0000000000a2', 'Zażółć "gęślą" 🎵', 'hash-b', 'user', NULL),
    ('00000000-0000-0000-0000-0000000000a3', 'demo', 'hash-c', 'demo', NULL);
INSERT INTO stations (id, name, description, created_by, is_started, consumed_queue_item_ids) VALUES
    ('00000000-0000-0000-0000-0000000000b1', 'Radio', E'tab\there\nnew line\r\\N \\. back\\slash', '00000000-0000-0000-0000-0000000000a1', true,
     ARRAY['00000000-0000-0000-0000-0000000000f1', '00000000-0000-0000-0000-0000000000f2']::uuid[]);
INSERT INTO api_keys (user_id, name, key_hash, key_prefix, scopes, station_ids) VALUES
    ('00000000-0000-0000-0000-0000000000a1', 'all', 'k1', 'sur_1', NULL, NULL),
    ('00000000-0000-0000-0000-0000000000a1', 'some', 'k2', 'sur_2', ARRAY['station.view', 'with "quotes", and comma', '', 'NULL'], '{}'),
    ('00000000-0000-0000-0000-0000000000a1', 'revoked', 'k3', 'sur_3', NULL, NULL);
INSERT INTO songs (id, title, file_path, uploaded_by, loudness, cue_in, audio_hash, artist, artists, artists_source) VALUES
    ('00000000-0000-0000-0000-0000000000c1', 'Song', 'Artist/Song.mp3', NULL, -14.37, 0.1, NULL,
     'Tyler, The Creator & "Ż"', ARRAY['Tyler, The Creator', '"Ż"', 'NULL', 'back\slash'], 'manual'),
    ('00000000-0000-0000-0000-0000000000c2', '\N', '/old/music/Second.mp3', '00000000-0000-0000-0000-0000000000a1', NULL, 1e-9, '',
     '', '{}', 'pending');
INSERT INTO artist_names (name) VALUES ('Earth, Wind & "Żar"'), (E'tab\tthe band');
INSERT INTO library_files (path, song_id, mtime) VALUES ('Artist/Song.mp3', '00000000-0000-0000-0000-0000000000c1', 1767225600);
INSERT INTO duplicate_dismissals (dismissal_id, song_id) VALUES
    ('00000000-0000-0000-0000-000000000081', '00000000-0000-0000-0000-0000000000c1'),
    ('00000000-0000-0000-0000-000000000081', '00000000-0000-0000-0000-0000000000c2');
INSERT INTO library_scan (key, last_scan_at) VALUES ('library', NOW());
INSERT INTO folder_cover_cache (folder_path, signature, covers) VALUES ('Artist', 's', ARRAY['00000000-0000-0000-0000-0000000000c1']::uuid[]);
INSERT INTO playlists (id, name, created_by, mode) VALUES ('00000000-0000-0000-0000-0000000000d1', 'Chart', '00000000-0000-0000-0000-0000000000a1', 'chart');
INSERT INTO playlist_songs (playlist_id, song_id) VALUES ('00000000-0000-0000-0000-0000000000d1', '00000000-0000-0000-0000-0000000000c1');
INSERT INTO station_songs (station_id, song_id) VALUES ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000c1');
INSERT INTO station_queue (id, station_id, song_id, position) VALUES
    ('00000000-0000-0000-0000-0000000000f1', '00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000c1', 0),
    ('00000000-0000-0000-0000-0000000000f2', '00000000-0000-0000-0000-0000000000b1', NULL, 1),
    ('00000000-0000-0000-0000-0000000000f3', '00000000-0000-0000-0000-0000000000b1', NULL, 2);
INSERT INTO station_chart_progress (station_id, playlist_id, run_key) VALUES
    ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000d1', 'auto_fill');
INSERT INTO demo_sandboxes (user_id, generation, seed, ready) VALUES
    ('00000000-0000-0000-0000-0000000000a3', uuid_generate_v4(), '{"schema_version": 15, "station_id": "00000000-0000-0000-0000-0000000000b1", "songs": [{"title": "a\tb\\"}]}', true);
INSERT INTO tts_python_packages (name, requirement) VALUES ('jedi', 'jedi>=0.19');
INSERT INTO tts_templates (id, name, kind, content, voices) VALUES
    ('00000000-0000-0000-0000-0000000000e1', 'Time', 'handlebars', E'It is {{time}}\n', '{"edge": "pl-PL-ZofiaNeural", "x": [1, 2.50, null]}');
INSERT INTO tts_templates (id, name, kind, content, one_off) VALUES
    ('00000000-0000-0000-0000-0000000000e2', 'Once', 'handlebars', 'Only today', true);
INSERT INTO station_tts_rules (station_id, template_id, trigger, placement, days, times, window_start) VALUES
    ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000e1', 'schedule', 'before', '{0,6}', '{08:00,23:59:59.5}', '06:00');
INSERT INTO tts_clips (id, cache_key, provider, text, file_path, duration_ms) VALUES
    ('00000000-0000-0000-0000-000000000011', 'key', 'edge', 'It is noon', '/old/tts/clips/key.mp3', 900);
INSERT INTO tts_blocks (queue_item_id, template_id, status, text, clip_id, planned_at, context_key) VALUES
    ('00000000-0000-0000-0000-0000000000f2', '00000000-0000-0000-0000-0000000000e1', 'ready', 'It is noon', '00000000-0000-0000-0000-000000000011', NOW(), 'c');
INSERT INTO roles (id, name, permissions, all_playlists_permissions) VALUES
    ('00000000-0000-0000-0000-000000000021', 'Editor', ARRAY['library.view'], ARRAY['playlist.view']);
INSERT INTO role_stations (role_id, station_id, permissions) VALUES
    ('00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-0000000000b1', ARRAY['station.queue']);
INSERT INTO role_playlists (role_id, playlist_id, permissions) VALUES
    ('00000000-0000-0000-0000-000000000021', '00000000-0000-0000-0000-0000000000d1', ARRAY['playlist.songs', 'playlist.edit']);
INSERT INTO user_roles (user_id, role_id) VALUES ('00000000-0000-0000-0000-0000000000a2', '00000000-0000-0000-0000-000000000021');
INSERT INTO station_mounts (station_id, path, is_default) VALUES ('00000000-0000-0000-0000-0000000000b1', '/radio.mp3', true);
INSERT INTO station_live_settings (station_id, enabled) VALUES ('00000000-0000-0000-0000-0000000000b1', true);
INSERT INTO station_streamers (id, station_id, username, password_hash) VALUES
    ('00000000-0000-0000-0000-000000000031', '00000000-0000-0000-0000-0000000000b1', 'dj', 'x');
INSERT INTO station_streamer_schedules (streamer_id, day_of_week, start_time, end_time) VALUES
    ('00000000-0000-0000-0000-000000000031', 4, '22:00', '02:00');
INSERT INTO station_streamer_sessions (streamer_id, expires_at) VALUES ('00000000-0000-0000-0000-000000000031', NOW() + INTERVAL '12 hours');
INSERT INTO live_broadcasts (id, station_id, streamer_id, streamer_name, recording_path, tracklist) VALUES
    ('00000000-0000-0000-0000-000000000032', '00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-000000000031', 'DJ', 'b1/show.mp3', true);
INSERT INTO live_broadcasts (station_id, kind, playlist_id, streamer_name, recording_clean, recording_ms) VALUES
    ('00000000-0000-0000-0000-0000000000b1', 'playlist', '00000000-0000-0000-0000-0000000000d1', 'Chart', false, 3600000);
INSERT INTO broadcast_tracks (broadcast_id, song_id, title, artist, artists, started_at, offset_ms) VALUES
    ('00000000-0000-0000-0000-000000000032', '00000000-0000-0000-0000-0000000000c1', 'Song', 'A "B" & C', ARRAY['A "B"', 'C'], '2026-01-02 03:04:05.678+00', 0);
INSERT INTO station_program_recording_settings (station_id, enabled, segment_minutes, max_gb) VALUES
    ('00000000-0000-0000-0000-0000000000b1', true, 180, 0);
INSERT INTO station_program_recordings (station_id, path, format, started_at, ended_at, bytes) VALUES
    ('00000000-0000-0000-0000-0000000000b1', 'b1/program/2026-01-02_03-00-00.mp3', 'mp3', '2026-01-02 03:00:00+00', NULL, 5);
INSERT INTO play_history (station_id, kind, title) SELECT '00000000-0000-0000-0000-0000000000b1', 'song', 'T' || n FROM generate_series(1, 25) n;
UPDATE play_history SET artists = ARRAY['A, "B"', 'C'] WHERE title = 'T1';
INSERT INTO listener_sessions (station_id, listener_hash, connected_at) VALUES ('00000000-0000-0000-0000-0000000000b1', 'h', NOW());
INSERT INTO listener_stats (station_id, listeners, recorded_at)
    SELECT '00000000-0000-0000-0000-0000000000b1', n, NOW() - n * INTERVAL '30 seconds' FROM generate_series(1, 5000) n;
INSERT INTO station_jingle_sets (id, station_id, name) VALUES ('00000000-0000-0000-0000-000000000041', '00000000-0000-0000-0000-0000000000b1', 'Idents');
INSERT INTO station_campaigns (id, station_id, name, advertiser, starts_on, ends_on, plays_per_day, days, window_start, window_end) VALUES
    ('00000000-0000-0000-0000-000000000091', '00000000-0000-0000-0000-0000000000b1', 'Spring', 'Acme', '2026-01-01', '2026-12-31', 8, '{0,6}', '06:00', '20:00');
INSERT INTO station_jingle_sets (station_id, name, campaign_id) VALUES ('00000000-0000-0000-0000-0000000000b1', 'Spring', '00000000-0000-0000-0000-000000000091');
INSERT INTO station_ad_breaks (station_id, times, max_seconds, opening_set_id, closing_template_id) VALUES
    ('00000000-0000-0000-0000-0000000000b1', '{07:30,12:00}', 90, '00000000-0000-0000-0000-000000000041', '00000000-0000-0000-0000-0000000000e1');
INSERT INTO ad_plays (station_id, campaign_id, spot_id, queue_item_id, campaign_name, advertiser, spot_name, duration_ms, started_at, ended_at, seconds_heard, completed, listeners) VALUES
    ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-000000000091', uuid_generate_v4(), uuid_generate_v4(), 'Spring', 'Acme', 'Sale', 30000, '2026-01-02 03:04:05+00', '2026-01-02 03:04:35+00', 29.75, true, 3);
INSERT INTO ad_campaign_days (campaign_id, day, station_id, campaign_name, advertiser, planned) VALUES
    ('00000000-0000-0000-0000-000000000091', '2026-01-02', '00000000-0000-0000-0000-0000000000b1', 'Spring', 'Acme', 8);
INSERT INTO station_jingles (id, set_id, name, file_path, duration_ms) VALUES
    ('00000000-0000-0000-0000-000000000042', '00000000-0000-0000-0000-000000000041', 'Ident', '/old/jingles/b1/ident.mp3', 3000);
INSERT INTO station_jingle_rules (station_id, set_id, trigger, placement) VALUES
    ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-000000000041', 'interval', 'after');
INSERT INTO jingle_blocks (queue_item_id, jingle_id, mode, overlay_offset_ms, duck, duck_db, overlay_target, lead_in_ms, lead_out_ms, airs_at) VALUES
    ('00000000-0000-0000-0000-0000000000f3', '00000000-0000-0000-0000-000000000042', 'bridge', 2500, false, -18.5, 'block', 0, 60000, '2026-01-02 03:04:05+00');
INSERT INTO webhooks (id, name, kind, events, config) VALUES
    ('00000000-0000-0000-0000-000000000051', 'Hook', 'generic', ARRAY['backup.failed'], '{"url": "https://example.com/?a=\"b\"", "secret": "ż"}');
INSERT INTO webhook_deliveries (webhook_id, event_id, event_type, payload) VALUES
    ('00000000-0000-0000-0000-000000000051', uuid_generate_v4(), 'backup.failed', '{}');
INSERT INTO upload_jobs (user_id) VALUES ('00000000-0000-0000-0000-0000000000a1');
INSERT INTO station_clocks (id, station_id, name) VALUES ('00000000-0000-0000-0000-000000000061', '00000000-0000-0000-0000-0000000000b1', 'Clock');
INSERT INTO station_clock_items (clock_id, position, source_type) VALUES ('00000000-0000-0000-0000-000000000061', 0, 'station_library');
INSERT INTO station_clock_progress (station_id, clock_id, run_key) VALUES
    ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-000000000061', 'auto_fill');
INSERT INTO station_rotations (station_id, playlist_id, pace) VALUES
    ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000d1', 'hourly');
INSERT INTO station_shuffle_played (station_id, source_key, song_id, cycle) VALUES
    ('00000000-0000-0000-0000-0000000000b1', 'station_library', '00000000-0000-0000-0000-0000000000c1', 2);
INSERT INTO station_sequence_progress (station_id, source_key, mode, last_song_id, last_index) VALUES
    ('00000000-0000-0000-0000-0000000000b1', 'station_library', 'sequential', '00000000-0000-0000-0000-0000000000c1', 0);
INSERT INTO station_slot_starts (station_id, run_key) VALUES ('00000000-0000-0000-0000-0000000000b1', 'schedule:1');
INSERT INTO station_schedules (station_id, day_of_week, start_time, end_time) VALUES ('00000000-0000-0000-0000-0000000000b1', 0, '00:00', '01:00');
INSERT INTO station_schedule_events (station_id, start_date, start_time, end_time, holiday_rule, excluded_dates) VALUES
    ('00000000-0000-0000-0000-0000000000b1', '2026-12-31', '23:00', '23:59:59', 'skip', '{2027-01-01,2028-02-29}');
INSERT INTO station_holidays (station_id, name, date, yearly) VALUES ('00000000-0000-0000-0000-0000000000b1', 'Leap day', '2028-02-29', true);
INSERT INTO station_auto_fill (station_id, clock_id) VALUES ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-000000000061');
INSERT INTO station_auto_fill_playlists (station_id, playlist_id) VALUES
    ('00000000-0000-0000-0000-0000000000b1', '00000000-0000-0000-0000-0000000000d1');
INSERT INTO user_two_factor (user_id, secret) VALUES ('00000000-0000-0000-0000-0000000000a1', 'BASE32');
INSERT INTO user_recovery_codes (user_id, code_hash) VALUES ('00000000-0000-0000-0000-0000000000a1', 'x');
INSERT INTO user_sessions (id, user_id, expires_at, refresh_hash) VALUES
    ('00000000-0000-0000-0000-000000000081', '00000000-0000-0000-0000-0000000000a1', NOW() + INTERVAL '7 days', 'r1'),
    ('00000000-0000-0000-0000-000000000082', '00000000-0000-0000-0000-0000000000a2', NOW() + INTERVAL '7 days', 'r2'),
    ('00000000-0000-0000-0000-000000000083', '00000000-0000-0000-0000-0000000000a1', NOW() + INTERVAL '7 days', 'r3');
INSERT INTO station_emergency (station_id, enabled, playlist_id, after_seconds) VALUES
    ('00000000-0000-0000-0000-0000000000b1', true, '00000000-0000-0000-0000-0000000000d1', 25);
INSERT INTO station_master_me (station_id, preset, settings, scope) VALUES
    ('00000000-0000-0000-0000-0000000000b1', 'youtube', '{"leveler_speed": 35, "eq_side_gain": 1.5}', 'all');
INSERT INTO station_stereo_tool (station_id, preset_name) VALUES ('00000000-0000-0000-0000-0000000000b1', 'Loud.sts');
INSERT INTO audit_log (username, method, route, path, status) VALUES ('admin', 'PUT', '/api/users/{id}', '/api/users/1', 200);
INSERT INTO backup_runs (id, trigger, state, file_name, finished_at) VALUES
    ('00000000-0000-0000-0000-000000000071', 'schedule', 'completed', 'surcast-old.zip', NOW());
-- Rows that migrations insert must not come back with their defaults.
UPDATE web_settings SET public_url = 'https://radio.example.com', self_signed_key = E'-----BEGIN-----\nabc\n';
UPDATE system_settings SET play_history_days = 7;
DELETE FROM tts_providers WHERE provider = 'gtts';
