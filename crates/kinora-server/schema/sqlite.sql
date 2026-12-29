-- Upstream Presenton schema at alembic head 026c0ba8b35c (SQLite), dumped from a
-- database the old stack created. Keeping it identical lets the Rust server open
-- existing installations and lets the old stack open databases this one creates.
CREATE TABLE alembic_version (
	version_num VARCHAR(32) NOT NULL, 
	CONSTRAINT alembic_version_pkc PRIMARY KEY (version_num)
);

CREATE TABLE api_keys (
	id VARCHAR(64) NOT NULL, 
	secret_hash VARCHAR(512) NOT NULL, 
	token_encrypted VARCHAR(1024), 
	user_id CHAR(32) NOT NULL, 
	created_by_id CHAR(32) NOT NULL, 
	label VARCHAR(120) NOT NULL, 
	created_at DATETIME NOT NULL, 
	expires_at DATETIME NOT NULL, 
	last_used_at DATETIME, 
	revoked_at DATETIME, 
	PRIMARY KEY (id), 
	FOREIGN KEY(created_by_id) REFERENCES user (id) ON DELETE CASCADE, 
	FOREIGN KEY(user_id) REFERENCES user (id) ON DELETE CASCADE
);

CREATE TABLE "async_presentation_generation_tasks" (
	id VARCHAR NOT NULL, 
	status VARCHAR NOT NULL, 
	message VARCHAR, 
	error JSON, 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	data JSON, 
	owner_id CHAR(32), 
	PRIMARY KEY (id), 
	CONSTRAINT fk_async_presentation_generation_tasks_owner_id_user FOREIGN KEY(owner_id) REFERENCES user (id) ON DELETE CASCADE
);

CREATE TABLE "async_tasks" (
	id VARCHAR NOT NULL, 
	type VARCHAR NOT NULL, 
	status VARCHAR NOT NULL, 
	message VARCHAR, 
	error JSON, 
	data JSON, 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	owner_id CHAR(32), payload JSON, 
	PRIMARY KEY (id), 
	CONSTRAINT fk_async_tasks_owner_id_user FOREIGN KEY(owner_id) REFERENCES user (id) ON DELETE CASCADE
);

CREATE TABLE "chat_history_messages" (
	id CHAR(32) NOT NULL, 
	presentation_id CHAR(32), 
	conversation_id CHAR(32) NOT NULL, 
	position INTEGER NOT NULL, 
	role VARCHAR NOT NULL, 
	content TEXT NOT NULL, 
	created_at DATETIME NOT NULL, 
	tool_calls JSON, 
	template_v2_id VARCHAR, 
	owner_id CHAR(32), 
	PRIMARY KEY (id), 
	CONSTRAINT fk_chat_history_messages_template_v2_id_template_v2 FOREIGN KEY(template_v2_id) REFERENCES template_v2 (id) ON DELETE CASCADE, 
	CONSTRAINT fk_chat_history_messages_owner_id_user FOREIGN KEY(owner_id) REFERENCES user (id) ON DELETE CASCADE, 
	FOREIGN KEY(presentation_id) REFERENCES presentations (id) ON DELETE CASCADE
);

CREATE TABLE font_uploads (
	id CHAR(32) NOT NULL, 
	created_at DATETIME NOT NULL, 
	filename VARCHAR NOT NULL, 
	path VARCHAR NOT NULL, 
	normalized_family_name VARCHAR NOT NULL, 
	family_name VARCHAR, 
	subfamily_name VARCHAR, 
	full_name VARCHAR, 
	postscript_name VARCHAR, 
	weight_class INTEGER, 
	width_class INTEGER, 
	format VARCHAR, 
	size_bytes INTEGER NOT NULL, 
	extras JSON, 
	PRIMARY KEY (id)
);

CREATE TABLE "imageasset" (
	id CHAR(32) NOT NULL, 
	created_at DATETIME NOT NULL, 
	is_uploaded BOOLEAN NOT NULL, 
	path VARCHAR NOT NULL, 
	extras JSON, 
	owner_id CHAR(32), 
	PRIMARY KEY (id), 
	CONSTRAINT fk_imageasset_owner_id_user FOREIGN KEY(owner_id) REFERENCES user (id) ON DELETE CASCADE
);

CREATE TABLE keyvaluesqlmodel (
	id CHAR(32) NOT NULL, 
	"key" VARCHAR NOT NULL, 
	value JSON, 
	PRIMARY KEY (id)
);

CREATE TABLE ollamapullstatus (
	id VARCHAR NOT NULL, 
	last_updated DATETIME, 
	status JSON, 
	PRIMARY KEY (id)
);

CREATE TABLE "presentation_layout_codes" (
	id INTEGER NOT NULL, 
	presentation CHAR(32) NOT NULL, 
	layout_id VARCHAR NOT NULL, 
	layout_name VARCHAR NOT NULL, 
	layout_code TEXT, 
	fonts JSON, 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	owner_id CHAR(32), 
	PRIMARY KEY (id), 
	CONSTRAINT fk_presentation_layout_codes_owner_id_user FOREIGN KEY(owner_id) REFERENCES user (id) ON DELETE CASCADE
);

CREATE TABLE "presentations" (
	id CHAR(32) NOT NULL, 
	content VARCHAR NOT NULL, 
	n_slides INTEGER NOT NULL, 
	language VARCHAR NOT NULL, 
	title VARCHAR, 
	file_paths JSON, 
	outlines JSON, 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	layout JSON, 
	structure JSON, 
	instructions VARCHAR, 
	tone VARCHAR, 
	verbosity VARCHAR, 
	include_table_of_contents BOOLEAN, 
	include_title_slide BOOLEAN, 
	web_search BOOLEAN, 
	theme JSON, 
	version VARCHAR(11) NOT NULL, 
	fonts JSON, 
	owner_id CHAR(32), generation_mode VARCHAR DEFAULT 'standard' NOT NULL, community_design_ids JSON, 
	PRIMARY KEY (id), 
	CONSTRAINT fk_presentations_owner_id_user FOREIGN KEY(owner_id) REFERENCES user (id) ON DELETE CASCADE
);

CREATE TABLE presenton_cloud_provider (
	id INTEGER NOT NULL, 
	issuer VARCHAR(512) NOT NULL, 
	subject VARCHAR(255) NOT NULL, 
	email VARCHAR(320) NOT NULL, 
	access_token_encrypted TEXT, 
	token_expires_at DATETIME, 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (id)
);

CREATE TABLE provider_settings (
	id INTEGER NOT NULL, 
	config JSON NOT NULL, 
	updated_at DATETIME NOT NULL, 
	PRIMARY KEY (id)
);

CREATE TABLE "slides" (
	id CHAR(32) NOT NULL, 
	presentation CHAR(32), 
	layout_group VARCHAR NOT NULL, 
	layout VARCHAR NOT NULL, 
	"index" INTEGER NOT NULL, 
	content JSON, 
	html_content VARCHAR, 
	speaker_note VARCHAR, 
	properties JSON, 
	ui JSON, 
	owner_id CHAR(32), 
	PRIMARY KEY (id), 
	CONSTRAINT fk_slides_owner_id_user FOREIGN KEY(owner_id) REFERENCES user (id) ON DELETE CASCADE, 
	FOREIGN KEY(presentation) REFERENCES presentations (id) ON DELETE CASCADE
);

CREATE TABLE "template_create_infos" (
	id CHAR(32) NOT NULL, 
	fonts JSON, 
	pptx_url VARCHAR, 
	slide_htmls JSON NOT NULL, 
	slide_image_urls JSON NOT NULL, 
	created_at DATETIME NOT NULL, 
	owner_id CHAR(32), 
	PRIMARY KEY (id), 
	CONSTRAINT fk_template_create_infos_owner_id_user FOREIGN KEY(owner_id) REFERENCES user (id) ON DELETE CASCADE
);

CREATE TABLE "template_v2" (
	id VARCHAR NOT NULL, 
	name VARCHAR NOT NULL, 
	description VARCHAR, 
	raw_layouts JSON, 
	components JSON, 
	layouts JSON, 
	assets JSON, 
	created_at DATETIME NOT NULL, 
	updated_at DATETIME NOT NULL, 
	merged_components JSON, 
	is_default BOOLEAN DEFAULT 0 NOT NULL, 
	owner_id CHAR(32), theme JSON, 
	PRIMARY KEY (id), 
	CONSTRAINT fk_template_v2_owner_id_user FOREIGN KEY(owner_id) REFERENCES user (id) ON DELETE CASCADE
);

CREATE TABLE "templates" (
	id CHAR(32) NOT NULL, 
	name VARCHAR NOT NULL, 
	description VARCHAR, 
	created_at DATETIME NOT NULL, 
	owner_id CHAR(32), 
	PRIMARY KEY (id), 
	CONSTRAINT fk_templates_owner_id_user FOREIGN KEY(owner_id) REFERENCES user (id) ON DELETE CASCADE
);

CREATE TABLE user (
	username VARCHAR(128) NOT NULL, 
	created_at DATETIME, 
	auth_version INTEGER DEFAULT 1 NOT NULL, 
	id CHAR(32) NOT NULL, 
	hashed_password VARCHAR(1024) NOT NULL, 
	is_active BOOLEAN NOT NULL, 
	is_superuser BOOLEAN NOT NULL, 
	is_verified BOOLEAN NOT NULL, admin_slot VARCHAR(32), 
	PRIMARY KEY (id)
);

CREATE TABLE "webhook_subscriptions" (
	id VARCHAR NOT NULL, 
	created_at DATETIME NOT NULL, 
	url VARCHAR NOT NULL, 
	secret VARCHAR, 
	event VARCHAR NOT NULL, 
	owner_id CHAR(32), 
	PRIMARY KEY (id), 
	CONSTRAINT fk_webhook_subscriptions_owner_id_user FOREIGN KEY(owner_id) REFERENCES user (id) ON DELETE CASCADE
);

CREATE INDEX ix_api_keys_created_by_id ON api_keys (created_by_id);

CREATE INDEX ix_api_keys_expires_at ON api_keys (expires_at);

CREATE INDEX ix_api_keys_revoked_at ON api_keys (revoked_at);

CREATE INDEX ix_api_keys_user_id ON api_keys (user_id);

CREATE INDEX ix_async_presentation_generation_tasks_owner_id ON async_presentation_generation_tasks (owner_id);

CREATE INDEX ix_async_tasks_owner_id ON async_tasks (owner_id);

CREATE INDEX ix_async_tasks_status ON async_tasks (status);

CREATE INDEX ix_async_tasks_type ON async_tasks (type);

CREATE INDEX ix_chat_history_messages_conversation_id ON chat_history_messages (conversation_id);

CREATE INDEX ix_chat_history_messages_owner_id ON chat_history_messages (owner_id);

CREATE INDEX ix_chat_history_messages_position ON chat_history_messages (position);

CREATE INDEX ix_chat_history_messages_presentation_id ON chat_history_messages (presentation_id);

CREATE INDEX ix_chat_history_messages_template_v2_id ON chat_history_messages (template_v2_id);

CREATE INDEX ix_font_uploads_normalized_family_name ON font_uploads (normalized_family_name);

CREATE INDEX ix_imageasset_owner_id ON imageasset (owner_id);

CREATE INDEX ix_keyvaluesqlmodel_key ON keyvaluesqlmodel ("key");

CREATE INDEX ix_presentation_layout_codes_owner_id ON presentation_layout_codes (owner_id);

CREATE INDEX ix_presentation_layout_codes_presentation ON presentation_layout_codes (presentation);

CREATE INDEX ix_presentations_owner_id ON presentations (owner_id);

CREATE INDEX ix_slides_owner_id ON slides (owner_id);

CREATE INDEX ix_slides_presentation ON slides (presentation);

CREATE INDEX ix_template_create_infos_owner_id ON template_create_infos (owner_id);

CREATE INDEX ix_template_v2_owner_id ON template_v2 (owner_id);

CREATE INDEX ix_templates_owner_id ON templates (owner_id);

CREATE UNIQUE INDEX ix_user_username ON user (username);

CREATE INDEX ix_webhook_subscriptions_event ON webhook_subscriptions (event);

CREATE INDEX ix_webhook_subscriptions_owner_id ON webhook_subscriptions (owner_id);

CREATE UNIQUE INDEX uq_user_admin_slot ON user (admin_slot);

INSERT INTO alembic_version (version_num) VALUES ('026c0ba8b35c');
