DROP INDEX communication_channel_source_ref;
CREATE UNIQUE INDEX communication_channel_source_ref
    ON communication (channel, source_ref)
    WHERE source_ref IS NOT NULL
      AND NOT (channel IN ('email_inbound', 'email_outbound')
               AND (source_ref LIKE 'eml:%' OR source_ref LIKE 'gmail:%'));
CREATE UNIQUE INDEX communication_project_email_source_ref
    ON communication (project_id, channel, source_ref)
    WHERE channel IN ('email_inbound', 'email_outbound')
      AND (source_ref LIKE 'eml:%' OR source_ref LIKE 'gmail:%');
