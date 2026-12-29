-- MariaDB dump of a small AzuraCast station. `{yesterday}` is filled in by the tests.

DROP TABLE IF EXISTS `role`;
CREATE TABLE `role` (
  `id` int(11) NOT NULL,
  `name` varchar(100) NOT NULL,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci;

LOCK TABLES `role` WRITE;
INSERT INTO `role` VALUES
(1,'Editors');
UNLOCK TABLES;

DROP TABLE IF EXISTS `role_permissions`;
CREATE TABLE `role_permissions` (
  `id` int(11) NOT NULL,
  `role_id` int(11) NOT NULL,
  `station_id` int(11) DEFAULT NULL,
  `action_name` varchar(50) NOT NULL,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci;

LOCK TABLES `role_permissions` WRITE;
INSERT INTO `role_permissions` VALUES
(1,1,1,'manage station media');
UNLOCK TABLES;

DROP TABLE IF EXISTS `settings`;
CREATE TABLE `settings` (
  `app_unique_identifier` char(36) NOT NULL,
  `base_url` varchar(255) DEFAULT NULL,
  `instance_name` varchar(255) DEFAULT NULL,
  `prefer_browser_url` tinyint(1) NOT NULL,
  `use_radio_proxy` tinyint(1) NOT NULL,
  `history_keep_days` smallint(6) NOT NULL,
  `always_use_ssl` tinyint(1) NOT NULL,
  `api_access_control` varchar(255) DEFAULT NULL,
  `enable_liquidsoap_editing` tinyint(4) NOT NULL,
  `enable_static_nowplaying` tinyint(1) NOT NULL,
  `analytics` varchar(50) DEFAULT NULL,
  `check_for_updates` tinyint(1) NOT NULL,
  `update_results` longtext DEFAULT NULL,
  `update_last_run` int(11) NOT NULL,
  `public_theme` varchar(50) DEFAULT NULL,
  `hide_album_art` tinyint(1) NOT NULL,
  `homepage_redirect_url` varchar(255) DEFAULT NULL,
  `default_album_art_url` varchar(255) DEFAULT NULL,
  `use_external_album_art_when_processing_media` tinyint(1) NOT NULL,
  `use_external_album_art_in_apis` tinyint(1) NOT NULL,
  `last_fm_api_key` varchar(255) DEFAULT NULL,
  `hide_product_name` tinyint(1) NOT NULL,
  `public_custom_css` longtext DEFAULT NULL,
  `public_custom_js` longtext DEFAULT NULL,
  `internal_custom_css` longtext DEFAULT NULL,
  `backup_enabled` tinyint(1) NOT NULL,
  `backup_time_code` varchar(4) DEFAULT NULL,
  `backup_exclude_media` tinyint(1) NOT NULL,
  `backup_keep_copies` smallint(6) NOT NULL,
  `backup_storage_location` int(11) DEFAULT NULL,
  `backup_last_run` int(11) NOT NULL,
  `backup_last_output` longtext DEFAULT NULL,
  `setup_complete_time` int(11) NOT NULL,
  `external_ip` varchar(45) DEFAULT NULL,
  `geolite_license_key` varchar(255) DEFAULT NULL,
  `geolite_last_run` int(11) NOT NULL,
  `mail_enabled` tinyint(1) NOT NULL,
  `mail_sender_name` varchar(255) DEFAULT NULL,
  `mail_sender_email` varchar(255) DEFAULT NULL,
  `mail_smtp_host` varchar(255) DEFAULT NULL,
  `mail_smtp_port` smallint(6) NOT NULL,
  `mail_smtp_username` varchar(255) DEFAULT NULL,
  `mail_smtp_password` varchar(255) DEFAULT NULL,
  `mail_smtp_secure` tinyint(1) NOT NULL,
  `avatar_service` varchar(25) DEFAULT NULL,
  `avatar_default_url` varchar(255) DEFAULT NULL,
  `sync_disabled` tinyint(1) NOT NULL,
  `sync_last_run` int(11) NOT NULL,
  `backup_format` varchar(255) DEFAULT NULL,
  `acme_email` varchar(255) DEFAULT NULL,
  `acme_domains` varchar(255) DEFAULT NULL,
  `ip_source` varchar(50) DEFAULT NULL,
  `enable_all_webhooks` tinyint(4) NOT NULL,
  `filter_local_user_urls` tinyint(4) NOT NULL,
  PRIMARY KEY (`app_unique_identifier`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci;

LOCK TABLES `settings` WRITE;
INSERT INTO `settings` VALUES
('1f20311f-a27f-6378-883f-2b7e1cf70fc0','https://radio.example.com',NULL,0,0,60,0,NULL,0,0,NULL,0,NULL,0,NULL,0,NULL,NULL,0,0,NULL,0,NULL,NULL,NULL,0,NULL,0,0,NULL,0,NULL,0,NULL,NULL,0,0,NULL,NULL,NULL,0,NULL,NULL,0,NULL,NULL,0,0,NULL,NULL,NULL,NULL,0,0);
UNLOCK TABLES;

DROP TABLE IF EXISTS `song_history`;
CREATE TABLE `song_history` (
  `id` int(11) NOT NULL,
  `song_id` varchar(50) NOT NULL,
  `station_id` int(11) NOT NULL,
  `timestamp_start` datetime(6) NOT NULL,
  `listeners_start` int(11) DEFAULT NULL,
  `timestamp_end` datetime(6) DEFAULT NULL,
  `listeners_end` int(11) DEFAULT NULL,
  `delta_total` int(11) NOT NULL,
  `delta_positive` int(11) NOT NULL,
  `delta_negative` int(11) NOT NULL,
  `delta_points` longtext DEFAULT NULL,
  `playlist_id` int(11) DEFAULT NULL,
  `request_id` int(11) DEFAULT NULL,
  `unique_listeners` int(11) DEFAULT NULL,
  `media_id` int(11) DEFAULT NULL,
  `duration` double DEFAULT NULL,
  `streamer_id` int(11) DEFAULT NULL,
  `text` varchar(512) DEFAULT NULL,
  `artist` varchar(255) DEFAULT NULL,
  `title` varchar(255) DEFAULT NULL,
  `album` varchar(200) DEFAULT NULL,
  `is_visible` tinyint(1) NOT NULL,
  `playlist_chain` longtext DEFAULT NULL,
  `timestamp_schedule_start` datetime(6) DEFAULT NULL,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci;

LOCK TABLES `song_history` WRITE;
INSERT INTO `song_history` VALUES
(1,'00000000000000000000000000000001',1,'{yesterday} 10:00:00.000000',3,'{yesterday} 10:03:00.000000',4,0,0,0,NULL,1,NULL,2,1,180,NULL,'Artist 1 - One','Artist 1','One',NULL,1,NULL,NULL),
(2,'00000000000000000000000000000002',1,'{yesterday} 10:03:00.000000',3,'{yesterday} 10:06:00.000000',4,0,0,0,NULL,1,NULL,2,2,180,NULL,'Artist 2 - Two','Artist 2','Two',NULL,1,NULL,NULL);
UNLOCK TABLES;

DROP TABLE IF EXISTS `station`;
CREATE TABLE `station` (
  `id` int(11) NOT NULL,
  `name` varchar(100) NOT NULL,
  `frontend_type` varchar(100) NOT NULL,
  `frontend_config` longtext DEFAULT NULL,
  `backend_type` varchar(100) NOT NULL,
  `backend_config` longtext DEFAULT NULL,
  `description` longtext DEFAULT NULL,
  `enable_requests` tinyint(1) NOT NULL,
  `request_delay` int(11) DEFAULT NULL,
  `enable_streamers` tinyint(1) NOT NULL,
  `needs_restart` tinyint(1) NOT NULL,
  `request_threshold` int(11) DEFAULT NULL,
  `url` varchar(255) DEFAULT NULL,
  `radio_base_dir` varchar(255) NOT NULL,
  `has_started` tinyint(1) NOT NULL,
  `adapter_api_key` varchar(150) DEFAULT NULL,
  `enable_public_page` tinyint(1) NOT NULL,
  `enable_public_api` tinyint(4) NOT NULL,
  `short_name` varchar(100) NOT NULL,
  `current_streamer_id` int(11) DEFAULT NULL,
  `is_streamer_live` tinyint(1) NOT NULL,
  `is_enabled` tinyint(1) NOT NULL,
  `api_history_items` smallint(6) NOT NULL,
  `disconnect_deactivate_streamer` int(11) DEFAULT NULL,
  `genre` varchar(255) DEFAULT NULL,
  `timezone` varchar(100) NOT NULL,
  `enable_on_demand` tinyint(1) NOT NULL,
  `media_storage_location_id` int(11) NOT NULL,
  `recordings_storage_location_id` int(11) NOT NULL,
  `enable_on_demand_download` tinyint(1) NOT NULL,
  `podcasts_storage_location_id` int(11) NOT NULL,
  `fallback_path` varchar(255) DEFAULT NULL,
  `enable_hls` tinyint(1) NOT NULL,
  `current_song_id` int(11) DEFAULT NULL,
  `branding_config` longtext DEFAULT NULL,
  `max_bitrate` smallint(6) NOT NULL,
  `max_mounts` smallint(6) NOT NULL,
  `max_hls_streams` smallint(6) NOT NULL,
  `requests_only_via_playlists` tinyint(4) NOT NULL,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci;

LOCK TABLES `station` WRITE;
INSERT INTO `station` VALUES
(1,'Radio Test','icecast','{\"port\":8000}','liquidsoap','{\"crossfade\":2.0,\"crossfade_type\":\"normal\",\"autodj_queue_length\":3,\"record_streams\":false}','It\'s a test; really',0,NULL,1,0,NULL,NULL,'/var/azuracast/stations/radio_test',1,NULL,1,1,'radio_test',NULL,0,1,5,NULL,NULL,'UTC',0,1,2,0,3,NULL,0,NULL,NULL,0,0,0,0);
UNLOCK TABLES;

DROP TABLE IF EXISTS `station_media`;
CREATE TABLE `station_media` (
  `id` int(11) NOT NULL,
  `song_id` varchar(50) NOT NULL,
  `title` varchar(255) DEFAULT NULL,
  `artist` varchar(255) DEFAULT NULL,
  `album` varchar(200) DEFAULT NULL,
  `length` double NOT NULL,
  `path` varchar(500) NOT NULL,
  `mtime` int(11) NOT NULL,
  `uploaded_at` int(11) NOT NULL,
  `isrc` varchar(15) DEFAULT NULL,
  `lyrics` longtext DEFAULT NULL,
  `unique_id` varchar(25) NOT NULL,
  `art_updated_at` int(11) NOT NULL,
  `text` varchar(512) DEFAULT NULL,
  `genre` varchar(255) DEFAULT NULL,
  `storage_location_id` int(11) NOT NULL,
  `extra_metadata` longtext DEFAULT NULL,
  `size` bigint(20) NOT NULL,
  `computed_auto_cue` longtext DEFAULT NULL,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci;

LOCK TABLES `station_media` WRITE;
INSERT INTO `station_media` VALUES
(1,'00000000000000000000000000000001','One','Artist 1','Album',2.0,'rock/one.wav',1700000000,1700000000,NULL,NULL,'000000000000000000000001',0,'Artist 1 - One',NULL,1,'{\"cue_in\":0.5}',32044,NULL),
(2,'00000000000000000000000000000002','Two','Artist 2','Album',2.0,'rock/two.wav',1700000000,1700000000,NULL,NULL,'000000000000000000000002',0,'Artist 2 - Two',NULL,1,NULL,32044,NULL),
(3,'00000000000000000000000000000003','Station ID','Artist 3','Album',2.0,'jingles/id.wav',1700000000,1700000000,NULL,NULL,'000000000000000000000003',0,'Artist 3 - Station ID',NULL,1,NULL,32044,NULL);
UNLOCK TABLES;

DROP TABLE IF EXISTS `station_mounts`;
CREATE TABLE `station_mounts` (
  `id` int(11) NOT NULL,
  `station_id` int(11) NOT NULL,
  `name` varchar(100) NOT NULL,
  `is_default` tinyint(1) NOT NULL,
  `fallback_mount` varchar(100) DEFAULT NULL,
  `enable_autodj` tinyint(1) NOT NULL,
  `autodj_format` varchar(10) DEFAULT NULL,
  `autodj_bitrate` smallint(6) DEFAULT NULL,
  `frontend_config` longtext DEFAULT NULL,
  `relay_url` varchar(255) DEFAULT NULL,
  `is_public` tinyint(1) NOT NULL,
  `authhash` varchar(255) DEFAULT NULL,
  `custom_listen_url` varchar(255) DEFAULT NULL,
  `display_name` varchar(255) NOT NULL,
  `is_visible_on_public_pages` tinyint(1) NOT NULL,
  `listeners_unique` int(11) NOT NULL,
  `listeners_total` int(11) NOT NULL,
  `max_listener_duration` int(11) NOT NULL,
  `intro_path` varchar(255) DEFAULT NULL,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci;

LOCK TABLES `station_mounts` WRITE;
INSERT INTO `station_mounts` VALUES
(1,1,'/radio.mp3',1,NULL,1,'mp3',128,NULL,NULL,0,NULL,NULL,'',1,0,0,0,NULL);
UNLOCK TABLES;

DROP TABLE IF EXISTS `station_playlist_media`;
CREATE TABLE `station_playlist_media` (
  `id` int(11) NOT NULL,
  `playlist_id` int(11) NOT NULL,
  `media_id` int(11) NOT NULL,
  `weight` int(11) NOT NULL,
  `last_played` int(11) NOT NULL,
  `is_queued` tinyint(1) NOT NULL,
  `folder_id` int(11) DEFAULT NULL,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci;

LOCK TABLES `station_playlist_media` WRITE;
INSERT INTO `station_playlist_media` VALUES
(1,1,1,1,0,0,NULL),
(2,1,2,2,0,0,NULL),
(3,2,3,1,0,0,NULL);
UNLOCK TABLES;

DROP TABLE IF EXISTS `station_playlists`;
CREATE TABLE `station_playlists` (
  `id` int(11) NOT NULL,
  `station_id` int(11) NOT NULL,
  `name` varchar(200) NOT NULL,
  `description` longtext DEFAULT NULL,
  `type` varchar(50) NOT NULL,
  `is_enabled` tinyint(1) NOT NULL,
  `play_per_songs` smallint(6) NOT NULL,
  `play_per_minutes` smallint(6) NOT NULL,
  `weight` smallint(6) NOT NULL,
  `source` varchar(50) NOT NULL,
  `include_in_requests` tinyint(1) NOT NULL,
  `playback_order` varchar(50) NOT NULL,
  `remote_url` varchar(255) DEFAULT NULL,
  `remote_type` varchar(25) DEFAULT NULL,
  `is_jingle` tinyint(1) NOT NULL,
  `play_per_hour_minute` smallint(6) NOT NULL,
  `remote_timeout` smallint(6) NOT NULL,
  `backend_options` varchar(255) DEFAULT NULL,
  `played_at` datetime(6) DEFAULT NULL,
  `include_in_on_demand` tinyint(1) NOT NULL,
  `avoid_duplicates` tinyint(1) NOT NULL,
  `queue_reset_at` datetime(6) DEFAULT NULL,
  `preserve_queue_on_restart` tinyint(4) NOT NULL,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci;

LOCK TABLES `station_playlists` WRITE;
INSERT INTO `station_playlists` VALUES
(1,1,'Rock',NULL,'default',1,0,0,3,'songs',1,'shuffle',NULL,'stream',0,0,0,'',NULL,0,1,NULL,0),
(2,1,'Jingles',NULL,'once_per_x_songs',1,3,0,3,'songs',1,'shuffle',NULL,'stream',1,0,0,'',NULL,0,1,NULL,0);
UNLOCK TABLES;

DROP TABLE IF EXISTS `station_schedules`;
CREATE TABLE `station_schedules` (
  `id` int(11) NOT NULL,
  `playlist_id` int(11) DEFAULT NULL,
  `streamer_id` int(11) DEFAULT NULL,
  `start_time` smallint(6) NOT NULL,
  `end_time` smallint(6) NOT NULL,
  `start_date` varchar(10) DEFAULT NULL,
  `end_date` varchar(10) DEFAULT NULL,
  `days` varchar(50) DEFAULT NULL,
  `loop_once` tinyint(1) NOT NULL,
  `prevent_requests` tinyint(4) NOT NULL,
  `reset_queue_at_start` tinyint(4) NOT NULL,
  `reset_queue_recursive` tinyint(4) NOT NULL,
  `play_only_via_groups` tinyint(4) NOT NULL,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci;

DROP TABLE IF EXISTS `station_streamer_broadcasts`;
CREATE TABLE `station_streamer_broadcasts` (
  `id` int(11) NOT NULL,
  `station_id` int(11) NOT NULL,
  `streamer_id` int(11) NOT NULL,
  `timestamp_start` datetime(6) NOT NULL,
  `timestamp_end` datetime(6) DEFAULT NULL,
  `recording_path` varchar(255) DEFAULT NULL,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci;

DROP TABLE IF EXISTS `station_streamers`;
CREATE TABLE `station_streamers` (
  `id` int(11) NOT NULL,
  `station_id` int(11) NOT NULL,
  `streamer_username` varchar(50) NOT NULL,
  `streamer_password` varchar(255) NOT NULL,
  `comments` longtext DEFAULT NULL,
  `is_active` tinyint(1) NOT NULL,
  `display_name` varchar(255) NOT NULL,
  `reactivate_at` int(11) DEFAULT NULL,
  `enforce_schedule` tinyint(1) NOT NULL,
  `art_updated_at` int(11) NOT NULL,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci;

LOCK TABLES `station_streamers` WRITE;
INSERT INTO `station_streamers` VALUES
(1,1,'ania','$argon2id$v=19$m=65536,t=4,p=1$THlqMlZremJEdHZoZmc1QQ$Q3ehZjUUYwhQAV571IHFXDnFnAQjfO2ugYQ/ADqXfI4',NULL,1,'DJ Ania',NULL,0,0);
UNLOCK TABLES;

DROP TABLE IF EXISTS `station_webhooks`;
CREATE TABLE `station_webhooks` (
  `id` int(11) NOT NULL,
  `station_id` int(11) NOT NULL,
  `type` varchar(100) NOT NULL,
  `is_enabled` tinyint(1) NOT NULL,
  `triggers` longtext DEFAULT NULL,
  `config` longtext DEFAULT NULL,
  `name` varchar(100) DEFAULT NULL,
  `metadata` longtext DEFAULT NULL,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci;

DROP TABLE IF EXISTS `storage_location`;
CREATE TABLE `storage_location` (
  `id` int(11) NOT NULL,
  `type` varchar(50) NOT NULL,
  `adapter` varchar(50) NOT NULL,
  `path` varchar(255) NOT NULL,
  `s3_credential_key` varchar(255) DEFAULT NULL,
  `s3_credential_secret` varchar(255) DEFAULT NULL,
  `s3_region` varchar(150) DEFAULT NULL,
  `s3_version` varchar(150) DEFAULT NULL,
  `s3_bucket` varchar(255) DEFAULT NULL,
  `s3_endpoint` varchar(255) DEFAULT NULL,
  `storage_quota` bigint(20) DEFAULT NULL,
  `storage_used` bigint(20) DEFAULT NULL,
  `dropbox_auth_token` varchar(255) DEFAULT NULL,
  `sftp_host` varchar(255) DEFAULT NULL,
  `sftp_username` varchar(255) DEFAULT NULL,
  `sftp_password` varchar(255) DEFAULT NULL,
  `sftp_port` int(11) DEFAULT NULL,
  `sftp_private_key` longtext DEFAULT NULL,
  `sftp_private_key_pass_phrase` varchar(255) DEFAULT NULL,
  `dropbox_app_key` varchar(50) DEFAULT NULL,
  `dropbox_app_secret` varchar(150) DEFAULT NULL,
  `dropbox_refresh_token` varchar(255) DEFAULT NULL,
  `s3_use_path_style` tinyint(1) DEFAULT NULL,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci;

LOCK TABLES `storage_location` WRITE;
INSERT INTO `storage_location` VALUES
(1,'station_media','local','/var/azuracast/stations/radio_test/media',NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL),
(2,'station_recordings','local','/var/azuracast/stations/radio_test/recordings',NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL),
(3,'station_podcasts','local','/var/azuracast/stations/radio_test/podcasts',NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL);
UNLOCK TABLES;

DROP TABLE IF EXISTS `user_has_role`;
CREATE TABLE `user_has_role` (
  `user_id` int(11) NOT NULL,
  `role_id` int(11) NOT NULL,
  PRIMARY KEY (`user_id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci;

LOCK TABLES `user_has_role` WRITE;
INSERT INTO `user_has_role` VALUES
(1,1);
UNLOCK TABLES;

DROP TABLE IF EXISTS `users`;
CREATE TABLE `users` (
  `id` int(11) NOT NULL,
  `email` varchar(100) NOT NULL,
  `auth_password` varchar(255) NOT NULL,
  `name` varchar(100) DEFAULT NULL,
  `locale` varchar(25) DEFAULT NULL,
  `created_at` int(11) NOT NULL,
  `updated_at` int(11) NOT NULL,
  `two_factor_secret` varchar(255) DEFAULT NULL,
  `show_24_hour_time` tinyint(1) DEFAULT NULL,
  `start_of_week` int(11) DEFAULT NULL,
  PRIMARY KEY (`id`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci;

LOCK TABLES `users` WRITE;
INSERT INTO `users` VALUES
(1,'jan@example.com','$argon2id$v=19$m=65536,t=4,p=1$THlqMlZremJEdHZoZmc1QQ$Q3ehZjUUYwhQAV571IHFXDnFnAQjfO2ugYQ/ADqXfI4','Jan',NULL,1700000000,1700000000,NULL,NULL,NULL);
UNLOCK TABLES;
