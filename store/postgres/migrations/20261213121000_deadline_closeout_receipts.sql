-- ENG-1530 closeout receipts share the reviewed task_disposition column. A
-- reviewed receipt (no closeout_id) still requires status='cancelled'. A
-- closeout receipt names its decision and the row's resulting status: keep
-- leaves the Deadline open, complete completes it, cancel and retire cancel
-- it. No new Deadline status value is introduced.
ALTER TABLE project_deadlines DROP CONSTRAINT deadline_task_disposition_cancelled;
ALTER TABLE project_deadlines ADD CONSTRAINT deadline_task_disposition_cancelled CHECK ( task_disposition IS NULL OR ( jsonb_typeof(task_disposition) = 'object' AND CASE WHEN task_disposition ? 'closeout_id' THEN (task_disposition->>'decision' = 'keep' AND status = 'open') OR (task_disposition->>'decision' = 'complete' AND status = 'complete') OR (task_disposition->>'decision' IN ('cancel', 'retire') AND status = 'cancelled') ELSE status = 'cancelled' END ) );
