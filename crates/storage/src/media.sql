-- Media downloads (HLS and DASH): "media" holds the choices as JSON and
-- "temporary" the work folder, to finish or resume after a restart.
ALTER TABLE downloads ADD COLUMN kind TEXT NOT NULL DEFAULT 'file';
ALTER TABLE downloads ADD COLUMN media TEXT;
ALTER TABLE downloads ADD COLUMN temporary TEXT;
