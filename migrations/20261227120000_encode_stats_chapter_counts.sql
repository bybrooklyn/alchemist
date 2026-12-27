-- ENC-2: Chapter preservation check.
--
-- Chapter counts of the source and of the finished output, so the job detail
-- can show when an encode lost chapters. NULL when not measured (encodes from
-- before this migration, or the output could not be probed).
ALTER TABLE encode_stats ADD COLUMN source_chapter_count INTEGER;
ALTER TABLE encode_stats ADD COLUMN output_chapter_count INTEGER;

INSERT OR REPLACE INTO schema_info (key, value) VALUES
    ('schema_version', '19'),
    ('min_compatible_version', '0.2.5'),
    ('last_updated', datetime('now'));
