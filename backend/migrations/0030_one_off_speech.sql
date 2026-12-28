-- ---------------------------------------------------------------
-- Speech written for one block alone
-- ---------------------------------------------------------------
-- It is a template that nobody else can choose. It is saved together with its
-- block, and deleted once that has left the queue.
ALTER TABLE tts_templates
    ADD COLUMN one_off BOOLEAN NOT NULL DEFAULT false;
