WITH activity AS MATERIALIZED (
    SELECT pid, query_id, state, wait_event_type, wait_event,
           greatest(0, extract(epoch FROM clock_timestamp() - query_start) * 1000)::bigint AS elapsed_ms
    FROM pg_catalog.pg_stat_activity
    WHERE datname = current_database()
      AND backend_type = 'client backend'
      AND pid <> pg_backend_pid()
), longest AS (
    SELECT pid, query_id, elapsed_ms, wait_event_type, wait_event
    FROM activity
    WHERE state = 'active'
    ORDER BY elapsed_ms DESC, pid
    LIMIT 10
), waiting AS (
    SELECT pid, query_id, elapsed_ms, wait_event
    FROM activity
    WHERE wait_event_type = 'Lock'
    ORDER BY elapsed_ms DESC, pid
    LIMIT 10
)
SELECT jsonb_build_object(
    'client_connections', count(*),
    'active_connections', count(*) FILTER (WHERE state = 'active'),
    'hidden_activity_rows', count(*) FILTER (WHERE state IS NULL),
    'lock_waits', count(*) FILTER (WHERE wait_event_type = 'Lock'),
    'longest_queries', coalesce(
        (SELECT jsonb_agg(to_jsonb(q) ORDER BY q.elapsed_ms DESC, q.pid) FROM longest q), '[]'::jsonb
    ),
    'waiting_on_locks', coalesce(
        (SELECT jsonb_agg(to_jsonb(w) || jsonb_build_object('blocking_pids', pg_blocking_pids(w.pid))
                          ORDER BY w.elapsed_ms DESC, w.pid) FROM waiting w), '[]'::jsonb
    )
)
FROM activity
